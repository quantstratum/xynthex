//! Replay equals live across rolls and a refresh, through the tape
//! encoders (XM3-07): every input is encoded with `run_files::input_bytes`
//! and decoded with `input_from_bytes`, and every output is compared in its
//! stable `xenc` encoding.

use rust_decimal_macros::dec;
use uuid::Uuid;
use xynthex_core::SimBookClock;
use xynthex_core::calendar::{Calendar, StrikeParams, days_from_civil};
use xynthex_core::exchange::Exchange;
use xynthex_core::funding::{FundingEngine, FundingParams};
use xynthex_core::ledger::Ledger;
use xynthex_core::ledger::collateral::MarginParams;
use xynthex_core::ledger::fees::{FeeBasis, FeeSchedule};
use xynthex_core::listing::{GridListing, Template};
use xynthex_core::posting::LedgeredExchange;
use xynthex_core::reference::{IndexSource, ReferenceEngine, ReferenceParams, VolSurface};
use xynthex_core::risk::Gate;
use xynthex_core::router::Router;
use xynthex_core::venue::{Venue, VenueInput, VenueOutput, VenueStep};
use xynthex_scenarios::run_files::{input_bytes, input_from_bytes};
use xynthex_scenarios::stable::Stable;
use xynthex_types::xenc::to_bytes;
use xynthex_types::{
    AccountId, AssetCode, BaseQ, CashQ, CashQuantum, Decimal, FeeScheduleId, InstrumentId, Lots,
    PublicationDecimals, Seq, SimDuration, SimTime, Ticks,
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
/// A venue under `grid` with `g`, before its listing.
fn venue(g: GridListing, perp: InstrumentId) -> (Venue, xynthex_core::BookClockSetter) {
    let t0 = g.calendar.anchor_instant;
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
    let cal = Calendar {
        day: dur_s(120),
        anchor_instant: t0,
        anchor_day: days_from_civil(2027, 12, 30),
        expiry_time_of_day: dur_s(40),
        min_listing_lead: dur_s(30),
    };
    let mut g = grid(cal);
    g.window = dur_s(30);
    g.strikes.refresh_interval = Some(cal.day);
    g.strikes.count = 8;
    g
}

fn d(s: &str) -> Decimal {
    Decimal::from_str_exact(s).unwrap()
}

/// One recorded input: its sequence, instant and tape body.
type Recorded = (u64, SimTime, Vec<u8>);

/// Live: applies every input of the run and keeps (input bytes, output
/// bytes). The index jumps 10 % on day 2, so the run has rolls and a
/// refresh.
fn live(seconds: u64) -> (Vec<Recorded>, Vec<Vec<u8>>) {
    let t0 = SimTime(1_000_000 * S);
    let (mut v, mut setter) = venue(rm3(t0), InstrumentId(6));
    let mut inputs = Vec::new();
    let mut outputs = Vec::new();
    let mut seq = 0_u64;
    let mut apply = |v: &mut Venue, t: SimTime, input: VenueInput| {
        seq += 1;
        setter.set(t).unwrap();
        let out = v.apply(Seq(seq), t, &input);
        assert!(!out.iter().any(VenueOutput::is_fatal), "{out:?}");
        inputs.push((seq, t, input_bytes(&input).unwrap()));
        for o in &out {
            outputs.push(to_bytes(&Stable(o)).unwrap());
        }
    };
    for input in [
        VenueInput::Fundamental(d("1000")),
        VenueInput::Step(VenueStep::Index),
        VenueInput::Step(VenueStep::GridListing),
    ] {
        apply(&mut v, t0, input);
    }
    for s in 1..=seconds {
        let t = SimTime(t0.0 + s * S);
        let f = if s < 2 * 120 { d("1000") } else { d("1100") };
        let mut list = vec![
            VenueInput::Fundamental(f),
            VenueInput::Step(VenueStep::Index),
            VenueInput::Step(VenueStep::Fixings),
            VenueInput::Step(VenueStep::Marks),
        ];
        if s % 120 == 40 {
            list.push(VenueInput::Step(VenueStep::Expiry));
            list.push(VenueInput::Step(VenueStep::GridLifecycle));
        }
        for input in list {
            apply(&mut v, t, input);
        }
    }
    (inputs, outputs)
}

#[test]
fn replay_from_encoded_inputs_equals_live_across_rolls() {
    let (inputs, live_out) = live(3 * 120 + 50);
    assert!(live_out.iter().any(|b| b[0] == 10), "no roll output");
    let t0 = SimTime(1_000_000 * S);
    let (mut v, mut setter) = venue(rm3(t0), InstrumentId(6));
    let mut replayed = Vec::new();
    for (seq, t, bytes) in &inputs {
        let input = input_from_bytes(bytes).unwrap();
        assert_eq!(&input_bytes(&input).unwrap(), bytes);
        setter.set(*t).unwrap();
        for o in v.apply(Seq(*seq), *t, &input) {
            replayed.push(to_bytes(&Stable(&o)).unwrap());
        }
    }
    assert_eq!(replayed.len(), live_out.len());
    assert_eq!(replayed, live_out);
}

/// The relation arbitrageur (XM3-17-2) hosted on the R-M3 grid, across its
/// rolls: a maker quotes every listed instrument around its first mark,
/// the agent trades through the venue, and replaying the encoded inputs
/// with no agent gives the live outputs.
mod relation_host {
    use super::*;
    use rust_decimal::MathematicalOps;
    use std::collections::{BTreeMap, BTreeSet};
    use xynthex_agents::arbitrageur::BookTop;
    use xynthex_agents::relation_arb::{
        LegRemoval, RelArbParams, RelEvent, Relation, RelationArbitrageur,
    };
    use xynthex_core::exchange::CoreInput;
    use xynthex_core::orders::{NewOrder, OrderCommand, OrderKind, Owner, Side, Tif};
    use xynthex_driver::agent::{Agent, AgentApi, AgentArrival, AgentSlot, ArrivalSink};
    use xynthex_driver::feed::{Conflation, Feed, LatencyModel, ReportRouter};
    use xynthex_driver::scheduler::{EventQueue, OrderKey, ScheduleError};
    use xynthex_types::{AgentId, ClOrdId, Ticks};

    const REL: AgentId = AgentId(2);

    /// Collects the agent's commands; the host applies them as inputs.
    struct Sink {
        now: SimTime,
        queue: EventQueue<(), AgentArrival, ()>,
        sent: Vec<OrderCommand>,
    }

    impl ArrivalSink<AgentArrival> for Sink {
        fn now(&self) -> SimTime {
            self.now
        }
        fn push_arrival(&mut self, t: SimTime, a: AgentArrival) -> Result<OrderKey, ScheduleError> {
            self.sent.push(a.command);
            self.queue.push_arrival(t, a)
        }
    }

    struct Host {
        venue: Venue,
        setter: xynthex_core::BookClockSetter,
        seq: u64,
        inputs: Vec<Recorded>,
        outputs: Vec<Vec<u8>>,
        feed: Feed,
        reports: ReportRouter,
        agent: RelationArbitrageur,
        slot: AgentSlot,
        sink: Sink,
        /// Instruments the maker quotes, its next ClOrdId and its orders
        /// waiting to be applied.
        quoted: BTreeSet<InstrumentId>,
        mm_cl: u64,
        mm_orders: Vec<OrderCommand>,
        expiries: BTreeSet<SimTime>,
        index: Decimal,
        /// Agent events waiting for delivery, in output order.
        pending: Vec<RelEvent>,
        /// Ids from here on were listed by a roll or a refresh: the maker
        /// leans their quotes 3 % above the mark (inside the 5 % price band
        /// of ADR 0027), so their edge is the largest and the agent trades a
        /// replacement end to end.
        lean_from: Option<u32>,
    }

    impl Host {
        fn apply(&mut self, t: SimTime, input: VenueInput) {
            self.seq += 1;
            self.setter.set(t).unwrap();
            let out = self.venue.apply(Seq(self.seq), t, &input);
            assert!(!out.iter().any(VenueOutput::is_fatal), "{out:?}");
            self.inputs
                .push((self.seq, t, input_bytes(&input).unwrap()));
            let mut core = Vec::new();
            for o in &out {
                self.outputs.push(to_bytes(&Stable(o)).unwrap());
                match o {
                    VenueOutput::Core(c) => core.push(c.clone()),
                    VenueOutput::Index(i) => self.index = i.value,
                    VenueOutput::Listed(s, _, fees) => {
                        if let Some(dated) = s.spec().dated {
                            self.expiries.insert(dated.expiry);
                        }
                        self.pending.push(RelEvent::Listed {
                            spec: s.clone(),
                            taker_bps: fees.taker_bps,
                        });
                    }
                    VenueOutput::Expiry(e) => self.pending.extend(
                        e.settlements
                            .iter()
                            .map(|s| RelEvent::Expired(s.instrument)),
                    ),
                    VenueOutput::Funding(f) => self.pending.push(RelEvent::Funding {
                        rate: f.rate,
                        mark: f.mark,
                    }),
                    VenueOutput::Mark(m) => self.quote(m.instrument, m.value),
                    _ => {}
                }
            }
            if let Some((_, msg)) = self.feed.on_outputs(t, &core).unwrap() {
                self.feed.deliver(&msg);
            }
            for (agent, _, report) in self.reports.on_outputs(t, &core).unwrap() {
                if agent == REL {
                    self.pending.push(RelEvent::Report(report));
                }
            }
        }

        /// The maker: one resting bid and ask 2 % around the first mark.
        fn quote(&mut self, id: InstrumentId, mark: Decimal) {
            if !self.quoted.insert(id) {
                return;
            }
            let tick = d("0.01");
            let (lo, hi) = if self.lean_from.is_some_and(|f| id.0 >= f) {
                (d("1.02"), d("1.04"))
            } else {
                (d("0.98"), d("1.02"))
            };
            let bid = (mark * lo / tick).floor().max(Decimal::ONE);
            let ask = (mark * hi / tick).ceil().max(bid + Decimal::ONE);
            for (side, ticks) in [(Side::Buy, bid), (Side::Sell, ask)] {
                self.mm_cl += 1;
                self.mm_orders.push(OrderCommand::New(NewOrder {
                    flags: xynthex_core::orders::OrderFlags::NONE,
                    owner: Owner::Agent(AgentId(1)),
                    account: MM,
                    cl_ord_id: ClOrdId(self.mm_cl),
                    instrument: id,
                    side,
                    qty: Lots(100_000),
                    kind: OrderKind::Limit {
                        price: Ticks(u128::try_from(ticks.trunc().mantissa()).unwrap()),
                        tif: Tif::Gtc,
                    },
                }));
            }
        }

        /// Delivers the pending events, then the market, and applies what
        /// the maker and the agent sent, until nothing is left at `t`.
        fn settle(&mut self, t: SimTime) {
            for _ in 0..50 {
                for cmd in std::mem::take(&mut self.mm_orders) {
                    self.apply(t, VenueInput::Order(CoreInput::Order(cmd)));
                }
                self.sink.now = t;
                let events = std::mem::take(&mut self.pending);
                {
                    let mut api = AgentApi::new(&mut self.slot, &mut self.sink);
                    for e in &events {
                        self.agent.on_event(&mut api, e);
                    }
                    let tops: BTreeMap<InstrumentId, BookTop> = self
                        .agent
                        .universe()
                        .into_iter()
                        .map(|i| {
                            let top = self.feed.top(i);
                            (
                                i,
                                BookTop {
                                    bid: top.bid,
                                    ask: top.ask,
                                },
                            )
                        })
                        .collect();
                    self.expiries.retain(|e| *e > t);
                    let discounts = self
                        .expiries
                        .iter()
                        .map(|e| {
                            let tau = Decimal::from(e.0 - t.0) / Decimal::from(31_536_000 * S);
                            (*e, (-(d("0.04") * tau)).exp())
                        })
                        .collect();
                    self.agent.on_event(
                        &mut api,
                        &RelEvent::Market {
                            t,
                            tops,
                            discounts,
                            index: self.index,
                        },
                    );
                }
                let sent = std::mem::take(&mut self.sink.sent);
                if sent.is_empty() && self.pending.is_empty() && self.mm_orders.is_empty() {
                    return;
                }
                for cmd in sent {
                    self.apply(t, VenueInput::Order(CoreInput::Order(cmd)));
                }
            }
        }
    }

    fn params() -> RelArbParams {
        RelArbParams {
            // Far below zero: it trades whatever the books, to exercise
            // packages, settlements and rolls, not profitability.
            tau: Decimal::from(-1_000),
            package: d("0.1"),
            deadline: SimDuration(500 * MS),
            option_cap: d("0.125"),
            funding_interval: dur_s(8 * 3_600),
            basis_intervals: 3,
            unwind_retries: 100,
            scan_interval: dur_s(5),
            slippage: xynthex_agents::relation_arb::Slippage::default(),
            relations: [
                Relation::CashAndCarry,
                Relation::PerpBasis,
                Relation::Calendar,
                Relation::Synthetic,
                Relation::Box,
            ]
            .into_iter()
            .collect(),
        }
    }

    /// Live with the agent: as [`super::live`], with the maker and the
    /// relation arbitrageur. Returns the recorded inputs, the outputs, the
    /// agent at the end and the first id not listed at `t0`.
    fn live_with_agent(seconds: u64) -> (Vec<Recorded>, Vec<Vec<u8>>, RelationArbitrageur, u32) {
        let t0 = SimTime(1_000_000 * S);
        let (venue, setter) = venue(rm3(t0), InstrumentId(6));
        let agent = RelationArbitrageur::new(params());
        let slot = AgentSlot::new(REL, TAKER, agent.descriptor(), SimDuration(1));
        let mut h = Host {
            venue,
            setter,
            seq: 0,
            inputs: Vec::new(),
            outputs: Vec::new(),
            feed: Feed::new(
                0,
                (0..2_000).map(InstrumentId),
                Conflation::EveryDelta,
                LatencyModel::Fixed(SimDuration(0)),
                1,
            )
            .unwrap(),
            reports: ReportRouter::new([(REL, LatencyModel::Fixed(SimDuration(0)))], 1)
                .with_accounts([(TAKER, REL)]),
            agent,
            slot,
            sink: Sink {
                now: t0,
                queue: EventQueue::new(),
                sent: Vec::new(),
            },
            quoted: BTreeSet::new(),
            mm_cl: 0,
            mm_orders: Vec::new(),
            expiries: BTreeSet::new(),
            index: d("1000"),
            pending: Vec::new(),
            lean_from: None,
        };
        for input in [
            VenueInput::Fundamental(d("1000")),
            VenueInput::Step(VenueStep::Index),
            VenueInput::Step(VenueStep::GridListing),
        ] {
            h.apply(t0, input);
        }
        h.settle(t0);
        // Ids from here on are listed by a roll or a refresh.
        let first_ids = h
            .agent
            .universe()
            .iter()
            .map(|i| i.0 + 1)
            .max()
            .unwrap_or(0);
        h.lean_from = Some(first_ids);
        for s in 1..=seconds {
            let t = SimTime(t0.0 + s * S);
            // The maker quotes each book once, around its first mark: a 3 %
            // move keeps those quotes inside the price band (ADR 0027), so
            // both sides of every book stay tradeable after it.
            let f = if s < 2 * 120 { d("1000") } else { d("1030") };
            let mut list = vec![
                VenueInput::Fundamental(f),
                VenueInput::Step(VenueStep::Index),
                VenueInput::Step(VenueStep::Fixings),
                VenueInput::Step(VenueStep::Marks),
            ];
            if s % 120 == 40 {
                list.push(VenueInput::Step(VenueStep::Expiry));
                list.push(VenueInput::Step(VenueStep::GridLifecycle));
            }
            for input in list {
                h.apply(t, input);
            }
            h.settle(t);
        }
        (h.inputs, h.outputs, h.agent, first_ids)
    }

    #[test]
    fn across_rolls_it_trades_and_replay_equals_live() {
        let (inputs, live_out, agent, first_ids) = live_with_agent(3 * 120 + 50);
        assert!(live_out.iter().any(|b| b[0] == 10), "no roll output");
        let records = agent.records();
        assert!(
            records.iter().any(|r| r.executed),
            "no package executed: {records:?}"
        );
        // A held leg settled at an expiry, and a package traded a calendar
        // and an instrument listed by a roll (ids after the first listing).
        assert!(
            records
                .iter()
                .any(|r| matches!(r.removal, Some(LegRemoval::Expiry(_)))),
            "no settled leg"
        );
        assert!(
            records
                .iter()
                .any(|r| r.relation == Relation::Calendar && r.executed),
            "no calendar executed"
        );
        // The replacements of the rolls reached the agent, one of them
        // executed in a package (the maker leans their quotes), and it kept
        // trading after the last roll (at 400 s).
        assert!(
            agent.universe().iter().any(|i| i.0 >= first_ids),
            "no roll listing reached the agent"
        );
        assert!(
            records
                .iter()
                .any(|r| r.executed && r.instruments.iter().any(|i| i.0 >= first_ids)),
            "no executed package on a replacement"
        );
        let t0 = SimTime(1_000_000 * S);
        assert!(
            records.iter().any(|r| r.started.0 > t0.0 + 400 * S),
            "no package after the last roll"
        );
        assert!(agent.adl_gaps().is_empty());
        // Replay with no agent equals live.
        let (mut v, mut setter) = venue(rm3(t0), InstrumentId(6));
        let mut replayed = Vec::new();
        for (seq, t, bytes) in &inputs {
            let input = input_from_bytes(bytes).unwrap();
            setter.set(*t).unwrap();
            for o in v.apply(Seq(*seq), *t, &input) {
                replayed.push(to_bytes(&Stable(&o)).unwrap());
            }
        }
        assert_eq!(replayed.len(), live_out.len());
        assert_eq!(replayed, live_out);
    }
}
