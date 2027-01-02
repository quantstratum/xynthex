//! The R-M2 scenario (XM2-18b, plan section 6 item 1, B5 configuration):
//! spot, perpetual, one option chain and the dated future on its expiry, the
//! market maker and the arbitrageur, and a 100 ms fundamental step, run
//! through the dispatch loop.
//!
//! - **Core:** [`Venue`], one input per dispatched event.
//! - **Calendars:** the fundamental every step; index, fixings, marks and
//!   collateral views every second; premium samples and funding on their
//!   intervals; the expiry at `T`; listings at `t_0`. A calendar re-arms the
//!   slot it just dispatched, until the end of the run.
//! - **Agents:** the market maker receives the published marks and its
//!   reports; the arbitrageur receives the feed's tops of its chain with the
//!   published index and `D(t, T)`, and its reports.
//! - **Tape:** in memory, one line per input and per output, with a hash of
//!   each stream (`run_files` writes it as a run directory).

use crate::Lines;
use crate::gate::{GateParams, ParityReport};
use crate::live::{Arrival, IngressSession, core_input};
use crate::stable::Stable;
use rust_decimal::MathematicalOps;
use std::collections::BTreeMap;
use std::num::NonZeroU64;
use uuid::Uuid;
use xynthex_agents::arbitrageur::{
    ArbEvent, ArbParams, Arbitrageur, BookTop, LegTerms, StrikeTerms,
};
use xynthex_agents::market_maker::{MarketMaker, MmEvent, QuoteParams};
use xynthex_agents::relation_arb::{RelArbParams, RelEvent, RelationArbitrageur};
use xynthex_core::book_vol::VolSource;
use xynthex_core::calendar::{Calendar, StrikeParams};
use xynthex_core::exchange::Exchange;
use xynthex_core::funding::{FundingEngine, FundingParams};
use xynthex_core::ledger::collateral::MarginParams;
use xynthex_core::ledger::fees::{FeeBasis, FeeSchedule};
use xynthex_core::ledger::{CcpFlow, Ledger, LedgerInput};
use xynthex_core::liquidation::{FundParams, LiquidationParams, LiquidationRecord};
use xynthex_core::outputs::CoreOutput as Order;
use xynthex_core::posting::LedgeredExchange;
use xynthex_core::reference::{
    IndexSource, MarkEvent, ReferenceEngine, ReferenceParams, VolSurface,
};
use xynthex_core::risk::{Gate, RateLimit};
use xynthex_core::router::Router;
use xynthex_core::scenario_margin::MarginRule;
use xynthex_core::sessions::{ExternalAccount, validate_external};
use xynthex_core::venue::{Venue, VenueInput, VenueOutput, VenueStep};
use xynthex_core::{BookClockSetter, SimBookClock};
use xynthex_driver::agent::{Agent, AgentApi, AgentDescriptor, AgentSlot};
use xynthex_driver::feed::{Conflation, Feed, FeedMessage, LatencyModel, ReportRouter};
use xynthex_driver::fundamental::FundamentalSource;
use xynthex_driver::scheduler::IngressItem;
use xynthex_driver::scheduler::{
    Admitted, Afap, AgentCx, CalendarCx, ClockMode, ControlEvent, CoreEvent, CoreMachine,
    CoreOutput, Dispatcher, EventQueue, FromIngress, Hooks, IngressClock, IngressKind, IngressPort,
    InputTape, Limits, NoSession, OrderKey, RouteCx, RunResults, ScheduleError, Slot, Speed,
    SystemStep, Trace,
};
use xynthex_kernels::fundamental::GbmJumpParams;
use xynthex_types::xenc::to_bytes;
use xynthex_types::{
    AccountId, AgentId, AssetCode, BaseQ, CashQ, CashQuantum, DatedTerms, Decimal, FeeScheduleId,
    InstrumentId, InstrumentKind, InstrumentSpec, Lots, OptionRight, PublicationDecimals, Seq,
    SimDuration, SimTime, Ticks, ValidatedSpec,
};

/// The market maker's account and agent.
pub const MM: AccountId = AccountId(1);
/// The arbitrageur's account and agent.
pub const ARB: AccountId = AccountId(2);
/// The noise trader's account and agent.
pub const NOISE: AccountId = AccountId(3);
/// The relation arbitrageur's account and agent (XM3-17), present only
/// when [`Rm2Config::relation_arb`] is set.
pub const RELARB: AccountId = AccountId(4);

/// The run's shape. Every instant is a whole millisecond after the epoch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rm2Config {
    /// The trigger cascade cap (XM8-15a): the most triggers one input
    /// fires. Recorded in the manifest's trigger block only when it is not
    /// [`xynthex_core::triggers::DEFAULT_CASCADE_CAP`].
    pub trigger_cap: u32,
    /// The declared external accounts, ascending by id (XM4-07b; gateway.md
    /// 7.1). Empty in every run before config schema 7.
    pub external: Vec<ExternalAccount>,
    /// The declared external feeds (`docs/design/gateway.md` 6.2, 13.2;
    /// XM4-09e): as R-FULL's. Empty in every run before
    /// config schema 8, which is written only for a run that declares one.
    pub external_feeds: Vec<xynthex_driver::external::ExternalFeedSpec>,
    /// Run seed.
    pub seed: u64,
    /// Run length.
    pub duration: SimDuration,
    /// Expiry of the chain and the future, after `t_0`.
    pub expiry: SimDuration,
    /// TWAP window `W`.
    pub window: SimDuration,
    /// Funding interval `H`.
    pub funding: SimDuration,
    /// Fundamental step.
    pub step: SimDuration,
    /// Strikes of the chain, in USDC.
    pub strikes: Vec<u64>,
    /// Arbitrageur `tau` in USDC per package.
    pub tau: Decimal,
    /// Arbitrageur on.
    pub arbitrageur: bool,
    /// The noise trader acts on one second in this many; 0 is off.
    pub noise_every: u64,
    /// `option_mark_interval` (ECON 5), a run parameter from config schema
    /// 4 (XM3-08). Default 1 s, the mark interval.
    pub option_mark_interval: SimDuration,
    /// `index.source` (ECON 4), a run parameter from config schema 4.
    /// Default `fundamental`.
    pub index_source: IndexSource,
    /// `lifecycle.listing` (ECON 3.6). R-M2 lists the declared set; a
    /// grid configuration is recorded and validated, and refused by
    /// [`Rm2Config::validate`] until a grid scenario runs it (R-M3,
    /// R-FULL).
    pub lifecycle: Lifecycle,
    /// `margin.rule` (ADR 0014 section 6, XM3-13): `xynthex-m2/1`, the
    /// default, keeps every golden; `xynthex-scenario-pm/1` is opt-in. In
    /// config schema 5 with its `pm.*`.
    pub margin_rule: MarginRule,
    /// `liq.*` (sub-step 2.9, XM3-11a). `None`, the default, keeps the M2
    /// behaviour and every golden; recorded from config schema 5.
    pub liquidation: Option<LiquidationParams>,
    /// `insurance.*` and `adl.*` (XM3-12). `None`: no endowment of the
    /// fund and the default `adl.max_shift`; recorded from config schema 5.
    pub fund: Option<FundParams>,
    /// The XM3-17 relation arbitrageur. `None`, the default, keeps the M2
    /// agents, every golden and the manifest; it has no config block before
    /// schema 5, so [`crate::run_files::write_run`] refuses `Some`.
    pub relation_arb: Option<RelArbParams>,
    /// `option_mark.vol_source` with its `book_vol.*` (ECON 6.6; XM3-09):
    /// `fundamental`, the default, keeps every golden. A run parameter from
    /// config schema 6 (XM3-20a).
    pub vol_source: VolSource,
    /// The controlled agent of the lockstep variant ([`crate::lockstep`];
    /// `docs/design/lockstep.md` 8, 11): it trades the arbitrageur's account,
    /// so the arbitrageur is off. `None`, the default, keeps every golden and
    /// manifest; recorded only in config schema 9
    /// ([`crate::run_files::CONFIG_SCHEMA_LOCKSTEP`]).
    pub controlled: Option<ControlledConfig>,
    /// The fundamental's feedback (ADR 0006; ADR 0017 section 2; XM6-23):
    /// the live adapter steps the kernel with the committed trades of each
    /// step's window. `exogenous`, the default, adds no term and keeps
    /// every golden and manifest; `linear-impact` is recorded in the
    /// fundamental block at [`crate::run_files::CONFIG_SCHEMA_RM2_FEEDBACK`]
    /// and covered by the scenario hash.
    pub feedback: xynthex_driver::fundamental::Feedback,
}

/// The controlled agent of a lockstep R-M2 run: agent 2 on the account
/// [`ARB`], tier `External` (CORE 5.6), with the controller's shim as its
/// kind, crate and version, and its decision schedule: one recurring timer
/// every `step` from the run start (`docs/design/lockstep.md` 1, 8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlledConfig {
    /// The controller's kind.
    pub kind: String,
    /// The controller's crate.
    pub crate_name: String,
    /// That crate's version.
    pub version: String,
    /// The decision latency `think`.
    pub think: SimDuration,
    /// The decision step.
    pub step: SimDuration,
    /// A second controlled agent, agent 3 on the noise trader's account
    /// [`NOISE`], with the same descriptor and step (ADR 0016 section 9
    /// test 7, XM5-14b); the noise trader is then off.
    pub second: bool,
    /// The venue's per-agent rate limit (`xynthex_core::risk::RateLimit`),
    /// which R-M2 does not have (ADR 0016 section 9 test 4, XM5-14b).
    pub rate_limit: Option<RateLimit>,
}

/// The second controlled agent of [`ControlledConfig::second`].
pub const SECOND: AccountId = NOISE;

impl ControlledConfig {
    /// The controlled agents with their accounts, ascending: agent 2 on
    /// [`ARB`], then agent 3 on [`NOISE`] if [`Self::second`].
    #[must_use]
    pub fn agents(&self) -> Vec<(AgentId, AccountId)> {
        let mut out = vec![(AgentId(ARB.get()), ARB)];
        if self.second {
            out.push((AgentId(SECOND.get()), SECOND));
        }
        out
    }

    /// The controlled agent's descriptor: tier `External`.
    #[must_use]
    pub fn descriptor(&self) -> AgentDescriptor {
        AgentDescriptor {
            kind: self.kind.clone(),
            crate_name: self.crate_name.clone(),
            version: self.version.clone(),
            tier: xynthex_tape::manifest::Tier::External,
            think: self.think,
        }
    }
}

/// `lifecycle.listing` and, under `grid`, its fields (ECON 3.6, 3.7, 3.9;
/// CORE 10.2 "Lifecycle parameters").
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Lifecycle {
    /// The declared set at `t_0`, never rolled: the M2 listing.
    #[default]
    Declared,
    /// The full grid at `t_0`, rolled from XM3-07.
    Grid(GridConfig),
}

/// The fields of a `grid` listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GridConfig {
    /// `calendar.*`, `expiry_time_of_day` and `min_listing_lead`.
    pub calendar: Calendar,
    /// `lifecycle.futures_second_weekly`.
    pub second_weekly: bool,
    /// `S_0` and `strikes.*`.
    pub strikes: StrikeParams,
}

impl Rm2Config {
    /// A short R-M2: 16 minutes, expiry at 15, a 60 s window, funding every
    /// 10 minutes, a 100 ms fundamental and five strikes.
    #[must_use]
    pub fn short(seed: u64) -> Self {
        let m = |n: u64| SimDuration::from_millis(n * 60_000).expect("minutes");
        Self {
            seed,
            duration: m(16),
            expiry: m(15),
            window: m(1),
            funding: m(10),
            step: SimDuration::from_millis(100).expect("ms"),
            strikes: vec![98, 99, 100, 101, 102],
            tau: Decimal::new(1, 2),
            arbitrageur: true,
            noise_every: 3,
            option_mark_interval: SEC,
            index_source: IndexSource::Fundamental,
            lifecycle: Lifecycle::Declared,
            margin_rule: MarginRule::M2,
            liquidation: None,
            fund: None,
            relation_arb: None,
            vol_source: VolSource::Fundamental,
            trigger_cap: xynthex_core::triggers::DEFAULT_CASCADE_CAP,
            external: Vec::new(),
            external_feeds: Vec::new(),
            controlled: None,
            feedback: xynthex_driver::fundamental::Feedback::Exogenous,
        }
    }

    /// Checks what building and running the venue of this configuration
    /// assume, so a configuration decoded from a manifest is refused instead
    /// of panicking in a constructor. Every duration is a whole number of
    /// milliseconds in `(0, MAX_HORIZON]`, so no instant of the run
    /// overflows [`SimTime`]; strikes are ascending in `[1, MAX_STRIKE]`.
    ///
    /// # Errors
    ///
    /// The name of the first field that is out of range.
    pub fn validate(&self) -> Result<(), &'static str> {
        use xynthex_driver::fundamental::{Feedback, feedback_factor};
        if self.trigger_cap == 0 {
            return Err("trigger_cap");
        }
        if self.feedback.validate().is_err() {
            return Err("feedback");
        }
        // Each counted kind's `lot * contract_size` has at most 9 decimals
        // (ADR 0017 section 2 (c)), as R-FULL checks it.
        if let Feedback::LinearImpact(p) = self.feedback {
            // Only the R-FULL host knows its makers.
            if p.instruments.by_makers() {
                return Err("feedback.instruments");
            }
            for spec in specs(self) {
                let s = spec.spec();
                let kind = match s.kind {
                    InstrumentKind::Option { .. } => continue,
                    k => k,
                };
                if p.instruments.counts(&kind) && feedback_factor(s.lot, s.contract_size).is_none()
                {
                    return Err("feedback.instruments");
                }
            }
        }
        self.validate_run()
    }

    /// [`Self::validate`], plus the rule of a live `serve` run (as
    /// `RFullConfig::validate_serve`): external accounts
    /// need a declared external feed, or they would never see a collateral
    /// view.
    ///
    /// # Errors
    ///
    /// The name of the first field that breaks a rule.
    pub fn validate_serve(&self) -> Result<(), &'static str> {
        self.validate()?;
        if !self.external.is_empty() && self.external_feeds.is_empty() {
            return Err("external_feeds");
        }
        Ok(())
    }

    fn validate_run(&self) -> Result<(), &'static str> {
        let mut others: Vec<AccountId> =
            constants().endowments.iter().map(|(a, _, _)| *a).collect();
        others.push(RELARB_ENDOWMENT.0);
        validate_external(&self.external, &others)?;
        if xynthex_driver::external::validate(&self.external_feeds).is_err() {
            return Err("external_feeds");
        }
        if let Some(c) = &self.controlled {
            // The controlled agent takes the arbitrageur's account; a
            // lockstep run has no external participant (lockstep.md 8).
            if self.arbitrageur {
                return Err("arbitrageur");
            }
            if !self.external.is_empty() || !self.external_feeds.is_empty() {
                return Err("controlled");
            }
            if c.step.0 == 0 || c.step.0 % 1_000_000 != 0 || c.step > self.duration {
                return Err("controlled.step");
            }
            if c.think.0 % 1_000_000 != 0 || c.think >= c.step {
                return Err("controlled.think");
            }
            // The second agent takes the noise trader's account.
            if c.second && self.noise_every != 0 {
                return Err("controlled.second");
            }
            if let Some(r) = c.rate_limit
                && (r.max_orders == 0
                    || r.window.0 == 0
                    || !r.window.0.is_multiple_of(1_000_000)
                    || r.window > MAX_HORIZON)
            {
                return Err("controlled.rate_limit");
            }
        }
        // As R-FULL: with feeds declared, each account's feed is one of
        // them; a run with none (schema 7) is not checked.
        if !self.external_feeds.is_empty() {
            let declared: Vec<u32> = self.external_feeds.iter().map(|f| f.id).collect();
            xynthex_core::sessions::validate_external_feeds(&self.external, &declared)?;
        }
        let in_range =
            |d: SimDuration| d.0 > 0 && d.0.is_multiple_of(1_000_000) && d <= MAX_HORIZON;
        for (field, d) in [
            ("duration", self.duration),
            ("expiry", self.expiry),
            ("window", self.window),
            ("funding", self.funding),
            ("step", self.step),
        ] {
            if !in_range(d) {
                return Err(field);
            }
        }
        if self.window > self.expiry {
            return Err("window");
        }
        // The premium interval must divide the funding interval.
        if !self
            .funding
            .0
            .is_multiple_of(constants().premium_interval.0)
        {
            return Err("funding");
        }
        if let Some(params) = &self.liquidation {
            params.validate_under(&self.margin_rule)?;
        }
        if let Some(fund) = &self.fund {
            fund.validate()?;
        }
        if let Some(pm) = self.margin_rule.pm() {
            pm.validate()?;
        }
        if let VolSource::Book(p) = &self.vol_source {
            p.validate(self.option_mark_interval)?;
        }
        if let Some(p) = &self.relation_arb {
            p.validate()?;
        }
        let ascending = self.strikes.windows(2).all(|w| w[0] < w[1]);
        if self.strikes.first().is_none_or(|k| *k == 0)
            || self.strikes.last().is_some_and(|k| *k > MAX_STRIKE)
            || !ascending
            || self.strikes.len() > MAX_STRIKES
        {
            return Err("strikes");
        }
        if self.tau.is_sign_negative() || self.tau > Decimal::from(MAX_STRIKE) {
            return Err("tau");
        }
        // The option mark instants are counted on the absolute clock, so
        // the start must be one of them (ECON 5).
        if !in_range(self.option_mark_interval)
            || !self.option_mark_interval.0.is_multiple_of(SEC.0)
            || !START.0.is_multiple_of(self.option_mark_interval.0)
        {
            return Err("option_mark_interval");
        }
        if let IndexSource::SpotBook {
            spot,
            max_spread_bps,
            max_move_bps,
        } = self.index_source
            && (spot != SPOT_ID
                || max_spread_bps <= Decimal::ZERO
                || max_move_bps.is_some_and(|m| m <= Decimal::ZERO))
        {
            return Err("index.source");
        }
        // Whatever else the reference engine refuses (a half-life too short
        // for its software `exp`, say) is refused here, after the specific checks above so they keep their own names, typed, and never
        // reaches the constructor of a run (CORE 10.2).
        ReferenceEngine::new(reference_params(self)).map_err(|_| "reference parameters")?;
        if let Lifecycle::Grid(grid) = &self.lifecycle {
            grid.calendar.validate().map_err(|_| "calendar")?;
            grid.strikes
                .validate_with(&grid.calendar)
                .map_err(|_| "strikes")?;
            // R-M2's agents and gate are built for one declared chain.
            return Err("lifecycle.listing");
        }
        Ok(())
    }
}

/// The most strikes a configuration may list.
const MAX_STRIKES: usize = 1_024;

/// The largest strike, and the largest `tau`, in USDC.
pub const MAX_STRIKE: u64 = 1_000_000_000;

/// The longest duration of a configuration: ten years of 365 days. Two of
/// them after the start are far inside [`SimTime`].
pub const MAX_HORIZON: SimDuration = SimDuration(315_360_000_000_000_000);

/// What R-M2 fixes for every run: the part of the venue and of the driver
/// that [`Rm2Config`] does not choose. The manifest records it in the
/// initial config block, and a test pins its encoding, so a change here
/// needs a new config schema version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Constants {
    /// High half of the trade id namespace; the low half is the run seed.
    pub namespace: u64,
    /// Margin rates of the gate and of the collateral views.
    pub margin: MarginParams,
    /// Publication decimals.
    pub decimals: PublicationDecimals,
    /// Fees of spot, the perpetual and the future.
    pub linear_fees: FeeSchedule,
    /// Fees of the options.
    pub option_fees: FeeSchedule,
    /// The endowments at the start: account, USDC quanta, XYZ quanta.
    pub endowments: Vec<(AccountId, CashQ, BaseQ)>,
    /// Reference price parameters.
    pub reference: ReferenceParams,
    /// Funding premium sample interval.
    pub premium_interval: SimDuration,
    /// Funding impact quantity.
    pub funding_impact_qty: Lots,
    /// Funding `c1`.
    pub funding_c1: Decimal,
    /// Funding rate cap.
    pub funding_cap: Decimal,
    /// Market data feed latency.
    pub feed_latency: LatencyModel,
    /// Latency of the marks to the market maker.
    pub marks_latency: SimDuration,
    /// Inbound latency of every agent.
    pub inbound_latency: SimDuration,
    /// Report latency per agent, in agent id order.
    pub report_latency: Vec<(AgentId, LatencyModel)>,
}

/// The constants of R-M2.
#[must_use]
pub fn constants() -> Constants {
    let ms = |n| SimDuration::from_millis(n).expect("ms");
    let report = LatencyModel::Exponential {
        floor: ms(1),
        mean: ms(2),
    };
    Constants {
        namespace: 0x5852_4d32,
        margin: MarginParams::default(),
        decimals: PublicationDecimals::default(),
        linear_fees: FeeSchedule {
            maker_bps: Decimal::NEGATIVE_ONE,
            taker_bps: dec(5),
            basis: FeeBasis::Notional,
        },
        option_fees: FeeSchedule {
            maker_bps: dec(3),
            taker_bps: dec(3),
            basis: FeeBasis::UnderlyingCapped {
                cap: Decimal::new(125, 3),
            },
        },
        endowments: vec![
            (MM, CashQ(10_000_000_000_000), BaseQ(100_000_000)),
            (ARB, CashQ(1_000_000_000_000), BaseQ(0)),
            (NOISE, CashQ(1_000_000_000_000), BaseQ(0)),
        ],
        reference: ReferenceParams {
            decimals: PublicationDecimals::default(),
            source: IndexSource::Fundamental,
            initial_index: dec(100),
            index_interval: SEC,
            mark_interval: SEC,
            option_mark_interval: SEC,
            fixing_interval: SEC,
            r: R,
            q: Decimal::ZERO,
            mark_max_spread_bps: dec(300),
            impact_qty: Lots(1),
            half_life: ms(60_000),
            fut_max_basis: Decimal::new(5, 2),
            perp_max_basis: Decimal::new(3, 2),
            // A high mark volatility, so the short-dated wings keep a bid.
            vol: VolSurface {
                sigma_base: dec(3),
                a: Decimal::new(-1, 1),
                c: Decimal::new(5, 1),
                f_min: Decimal::new(5, 1),
                f_max: dec(3),
                tau_ref: ms(30 * 86_400_000),
                beta: Decimal::ZERO,
            },
            vol_source: xynthex_core::book_vol::VolSource::Fundamental,
        },
        premium_interval: ms(60_000),
        funding_impact_qty: Lots(1),
        funding_c1: Decimal::new(5, 4),
        funding_cap: Decimal::new(75, 4),
        feed_latency: LatencyModel::Fixed(ms(2)),
        marks_latency: ms(1),
        inbound_latency: ms(1),
        report_latency: vec![
            (AgentId(MM.get()), report),
            (AgentId(ARB.get()), report),
            (AgentId(NOISE.get()), LatencyModel::Fixed(ms(1))),
        ],
    }
}

/// The process id of the fundamental's random stream (CORE 6.2).
pub const FUNDAMENTAL_STREAM: u32 = 1;

/// The fundamental's process parameters.
#[must_use]
pub fn fundamental_params() -> GbmJumpParams {
    GbmJumpParams {
        s0: dec(100),
        mu: Decimal::ZERO,
        sigma: Decimal::new(8, 1),
        jump_rate: dec(50),
        jump_mean: Decimal::ZERO,
        jump_std: Decimal::new(1, 2),
    }
}

fn noise_descriptor() -> AgentDescriptor {
    AgentDescriptor {
        kind: "noise".to_owned(),
        crate_name: "xynthex-scenarios".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        tier: xynthex_tape::manifest::Tier::CrossPlatform,
        think: SimDuration(0),
    }
}

/// The agents of a run of `cfg`, in agent id order, each with its account
/// and its descriptor: what the manifest records of them (CORE 10.2).
#[must_use]
pub fn agents(cfg: &Rm2Config) -> Vec<(AgentId, AccountId, AgentDescriptor)> {
    let mut out = vec![(
        AgentId(MM.get()),
        MM,
        MarketMaker::new(std::iter::empty()).descriptor(),
    )];
    if cfg.arbitrageur {
        let arb = Arbitrageur::new(ArbParams {
            tau: cfg.tau,
            package: Decimal::ONE,
            deadline: SimDuration(0),
            strikes: Vec::new(),
        });
        out.push((AgentId(ARB.get()), ARB, arb.descriptor()));
    }
    if cfg.noise_every > 0 {
        out.push((AgentId(NOISE.get()), NOISE, noise_descriptor()));
    }
    if let Some(p) = &cfg.relation_arb {
        out.push((
            AgentId(RELARB.get()),
            RELARB,
            RelationArbitrageur::new(p.clone()).descriptor(),
        ));
    }
    out
}

const SPOT: InstrumentId = InstrumentId(0);

/// The spot instrument's id in every listing order: the declared one of
/// R-M2 and the ECON 3.1 grid order both list spot first. `index.source =
/// spot_book` names it.
pub const SPOT_ID: InstrumentId = InstrumentId(0);
const PERP: InstrumentId = InstrumentId(1);
/// The perpetual's id in every listing order (after spot).
pub const PERP_ID: InstrumentId = PERP;
const FUT: InstrumentId = InstrumentId(2);
/// The future's id in every listing order (after spot and the perpetual).
pub const FUT_ID: InstrumentId = FUT;
const T0: SimTime = SimTime(0);

fn dec(v: u64) -> Decimal {
    Decimal::from(v)
}

fn option_id(n: usize, right: OptionRight) -> InstrumentId {
    let base = 3 + 2 * u32::try_from(n).unwrap_or(0);
    InstrumentId(if right == OptionRight::Call {
        base
    } else {
        base + 1
    })
}

fn spec(
    id: InstrumentId,
    kind: InstrumentKind,
    expiry: SimTime,
    window: SimDuration,
) -> ValidatedSpec {
    let (m, lot) = match kind {
        InstrumentKind::Spot => (Decimal::ONE, Decimal::new(1, 3)),
        InstrumentKind::Perpetual => (Decimal::ONE, Decimal::ONE),
        InstrumentKind::Future => (Decimal::new(1, 2), Decimal::ONE),
        InstrumentKind::Option { .. } => (Decimal::new(1, 1), Decimal::ONE),
    };
    let mut spec = InstrumentSpec {
        id,
        symbol: String::new(),
        kind,
        underlying: AssetCode::new("XYZ").expect("code"),
        quote: AssetCode::new("USDC").expect("code"),
        settlement: AssetCode::new("USDC").expect("code"),
        contract_size: m,
        tick: Decimal::new(1, 2),
        lot,
        min_qty: Lots(1),
        max_qty: Lots(1_000_000),
        fee_schedule: FeeScheduleId(0),
        dated: kind.is_dated().then_some(DatedTerms {
            expiry,
            listing_time: T0,
            settlement_window: window,
            date_key: None,
        }),
    };
    spec.symbol = spec.canonical_symbol().expect("symbol");
    spec.validate(CashQuantum::MICRO).expect("valid spec")
}

/// The listed instruments, in id order: the venue is built with them, so
/// no `Listed` output names them.
#[must_use]
pub fn specs(cfg: &Rm2Config) -> Vec<ValidatedSpec> {
    let expiry = SimTime(cfg.expiry.0);
    let mut out = vec![
        spec(SPOT, InstrumentKind::Spot, expiry, cfg.window),
        spec(PERP, InstrumentKind::Perpetual, expiry, cfg.window),
        spec(FUT, InstrumentKind::Future, expiry, cfg.window),
    ];
    for (n, strike) in cfg.strikes.iter().enumerate() {
        for right in [OptionRight::Call, OptionRight::Put] {
            out.push(spec(
                option_id(n, right),
                InstrumentKind::Option {
                    strike: *strike,
                    right,
                },
                expiry,
                cfg.window,
            ));
        }
    }
    out
}

/// The arbitrageur's view of the chain: one entry per strike.
fn strike_terms(cfg: &Rm2Config, specs: &[ValidatedSpec]) -> Vec<StrikeTerms> {
    let leg = |id: InstrumentId, s: &ValidatedSpec, bps: u64| LegTerms {
        instrument: id,
        tick: s.spec().tick,
        contract_size: s.spec().contract_size,
        lot: s.spec().lot,
        taker_bps: dec(bps),
    };
    let fut = &specs[2];
    cfg.strikes
        .iter()
        .enumerate()
        .map(|(n, strike)| {
            let c = option_id(n, OptionRight::Call);
            let p = option_id(n, OptionRight::Put);
            let cs = &specs[usize::try_from(c.get()).unwrap_or(0)];
            StrikeTerms {
                strike: dec(*strike),
                call: leg(c, cs, 3),
                put: leg(p, cs, 3),
                future: leg(FUT, fut, 5),
                option_cap: Decimal::new(125, 3),
                expiry_ms: i64::try_from(cfg.expiry.0 / 1_000_000).unwrap_or(i64::MAX),
            }
        })
        .collect()
}

/// The discount factor `D(t, T)` at the run's rate, in `Decimal`.
fn discount(t: SimTime, expiry: SimTime) -> Decimal {
    let tau =
        Decimal::from(expiry.0.saturating_sub(t.0)) / Decimal::from(31_536_000_000_000_000_u64);
    (-(R * tau)).checked_exp().unwrap_or(Decimal::ONE) // f64-gate: decimal
}

fn fees(k: &Constants, spec: &ValidatedSpec) -> FeeSchedule {
    if matches!(spec.spec().kind, InstrumentKind::Option { .. }) {
        k.option_fees
    } else {
        k.linear_fees
    }
}

const R: Decimal = Decimal::from_parts(4, 0, 0, false, 2);

/// The relation arbitrageur's endowment: as the market maker's.
const RELARB_ENDOWMENT: (AccountId, CashQ, BaseQ) =
    (RELARB, CashQ(10_000_000_000_000), BaseQ(100_000_000));

/// The venue of `cfg` with the declared external accounts `external`
/// (account, `max_sessions`) and no input applied: for gateway tests that
/// drive sessions through ingress without the R-M2 agents (XM4-09).
#[must_use]
pub fn external_venue(cfg: &Rm2Config, external: &[(AccountId, u32)]) -> (Venue, BookClockSetter) {
    let (venue, setter) = venue(cfg);
    (
        venue
            .with_external_accounts(external.iter().copied())
            .expect("valid external accounts"),
        setter,
    )
}

pub(crate) fn venue(cfg: &Rm2Config) -> (Venue, BookClockSetter) {
    let k = constants();
    let mut endowments = k.endowments.clone();
    if cfg.relation_arb.is_some() {
        endowments.push(RELARB_ENDOWMENT);
    }
    endowments.extend(cfg.external.iter().map(|e| (e.account, e.cash, e.base)));
    let accounts: Vec<AccountId> = endowments.iter().map(|(a, _, _)| *a).collect();
    let (clock, setter) = SimBookClock::pair();
    let router = Router::new(clock, Uuid::from_u64_pair(k.namespace, cfg.seed), false);
    let mut ledger = Ledger::new(
        CashQuantum::MICRO,
        &accounts,
        specs(cfg)
            .into_iter()
            .map(|s| {
                let f = fees(&k, &s);
                (s, f)
            })
            .collect(),
    )
    .expect("ledger");
    ledger
        .apply(&LedgerInput::Endowment {
            seq: Seq(0),
            t: T0,
            grants: endowments,
        })
        .expect("endowment");
    if let Some(fund) = cfg.fund {
        ledger
            .apply(&LedgerInput::InsuranceEndowment {
                seq: Seq(0),
                t: T0,
                amount: CashQ(fund.endowment),
            })
            .expect("insurance endowment");
    }
    let exchange = LedgeredExchange::new(
        Exchange::new(
            router,
            Gate::new(k.margin, cfg.controlled.as_ref().and_then(|c| c.rate_limit))
                .with_rule(cfg.margin_rule.clone()),
        ),
        ledger,
    )
    .expect("venue");
    let refs = ReferenceEngine::new(reference_params(cfg)).expect("references");
    let funding = FundingEngine::new(
        FundingParams {
            interval: cfg.funding,
            premium_interval: k.premium_interval,
            impact_qty: k.funding_impact_qty,
            r: k.reference.r,
            q: k.reference.q,
            c1: k.funding_c1,
            cap: k.funding_cap,
        },
        &[PERP],
    )
    .expect("funding");
    let mut venue = Venue::new(exchange, refs, funding, k.margin, k.decimals, accounts)
        .with_external_accounts(cfg.external.iter().map(|e| (e.account, e.max_sessions)))
        .expect("external accounts: validated with the configuration");
    if let Some(params) = cfg.liquidation {
        venue = venue.with_liquidation(params);
    }
    if let Some(fund) = cfg.fund {
        venue = venue.with_adl_max_shift(fund.max_shift);
    }
    venue.set_trigger_cascade_cap(cfg.trigger_cap);
    (venue, setter)
}

/// The reference parameters of a run of `cfg`: the pinned constants with
/// its run parameters.
fn reference_params(cfg: &Rm2Config) -> xynthex_core::reference::ReferenceParams {
    let mut reference = constants().reference;
    reference.option_mark_interval = cfg.option_mark_interval;
    reference.source = cfg.index_source;
    reference.vol_source = cfg.vol_source;
    reference
}

/// The class 0 events of R-M2 and R-FULL: the scheduled stop at the end of
/// the run (CORE 2.3), and the operator's items admitted through ingress
/// (`docs/design/gateway.md` 4.2). A run started without ingress has only
/// the first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    /// The scheduled stop at the end of the run.
    Stop,
    /// A class 0 item admitted through ingress: the operator's stop or
    /// speed change, or a session open (XM4-07b-2).
    Operator(Admitted<IngressSession>),
    /// The stop of a lockstep controller's `end`, recorded as an operator
    /// stop (`docs/design/lockstep.md` 6; [`crate::lockstep`]).
    EndStop,
    /// The driver's top up of an agent account in a continuous run
    /// (XM9-M4; continuous market design 9.3).
    Adjust(xynthex_core::venue::AccountAdjust),
}

impl Control {
    /// The core input: the trace is dropped here (gateway.md 4.1), and a
    /// speed change records the factor the mode uses, `speed.value()`.
    #[must_use]
    pub fn input(self) -> VenueInput {
        match self {
            Self::Stop | Self::EndStop => VenueInput::Stop,
            Self::Adjust(adjust) => VenueInput::AccountAdjust(adjust),
            Self::Operator(admitted) => match admitted.item.kind {
                IngressKind::Stop => VenueInput::Stop,
                IngressKind::SpeedChange(k) => VenueInput::SpeedChange(k.value()),
                IngressKind::Session(item) => core_input(item, admitted.item.from),
                IngressKind::AccountOpen(open) => VenueInput::AccountOpen(open),
                IngressKind::AccountAdjust(adjust) => VenueInput::AccountAdjust(adjust),
            },
        }
    }
}

impl ControlEvent for Control {
    fn is_stop(&self) -> bool {
        matches!(self.input(), VenueInput::Stop)
    }

    fn is_operator_stop(&self) -> bool {
        matches!(
            self,
            Self::EndStop
                | Self::Operator(Admitted {
                    item: xynthex_driver::scheduler::IngressItem {
                        kind: IngressKind::Stop,
                        ..
                    },
                    ..
                })
        )
    }

    fn speed_change(&self) -> Option<Speed> {
        match self {
            Self::Operator(admitted) => match admitted.item.kind {
                IngressKind::SpeedChange(k) => Some(k),
                _ => None,
            },
            Self::Stop | Self::EndStop | Self::Adjust(_) => None,
        }
    }
}

impl FromIngress<IngressSession> for Control {
    fn from_ingress(admitted: Admitted<IngressSession>) -> Self {
        Self::Operator(admitted)
    }

    fn ingress_trace(&self) -> Option<Trace> {
        match self {
            Self::Operator(admitted) => Some(admitted.item.trace),
            Self::Stop | Self::EndStop | Self::Adjust(_) => None,
        }
    }
}

/// A run whose ingress carries operator items only.
impl FromIngress<NoSession> for Control {
    fn from_ingress(admitted: Admitted<NoSession>) -> Self {
        let kind = match admitted.item.kind {
            IngressKind::Session(never) => match never {},
            IngressKind::SpeedChange(k) => IngressKind::SpeedChange(k),
            IngressKind::Stop => IngressKind::Stop,
            IngressKind::AccountOpen(open) => IngressKind::AccountOpen(open),
            IngressKind::AccountAdjust(adjust) => IngressKind::AccountAdjust(adjust),
        };
        Self::Operator(Admitted {
            item: IngressItem {
                from: admitted.item.from,
                kind,
                trace: admitted.item.trace,
            },
            t_adm: admitted.t_adm,
        })
    }

    fn ingress_trace(&self) -> Option<Trace> {
        match self {
            Self::Operator(admitted) => Some(admitted.item.trace),
            Self::Stop | Self::EndStop | Self::Adjust(_) => None,
        }
    }
}

/// A class 4 delivery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delivery {
    /// Start both agents.
    Start,
    /// The published marks of one input, to the market maker.
    Marks(Vec<MarkEvent>),
    /// A feed delivery, with the index published when its batch was emitted;
    /// the arbitrageur reads the replica after it.
    Feed(FeedMessage, Decimal),
    /// An execution report.
    Report(AgentId, Order),
    /// Published funding records and settled instruments, to the relation
    /// arbitrageur only.
    Relation(Vec<RelEvent>),
    /// External feed `feed`'s release at `at`, as R-FULL's (gateway.md 6.2):
    /// the loop tells the hub; no agent reads it.
    FeedRelease {
        /// The feed.
        feed: u32,
        /// The release instant.
        at: SimTime,
    },
    /// The decision timer of a controlled agent of the lockstep variant
    /// ([`crate::lockstep`]; `docs/design/lockstep.md` 1). R-M2 itself never
    /// schedules one.
    Decide(AgentId),
    /// A funding flow of a controlled agent's account, at the marks
    /// latency after its funding event (ADR 0016 sections 4 and 12;
    /// XM5-14b). R-M2 itself never schedules one.
    AccountFunding(AgentId, CcpFlow, SimTime),
}

/// A venue output as the loop sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Out(pub VenueOutput);

impl CoreOutput for Out {
    fn is_fatal(&self) -> bool {
        self.0.is_fatal()
    }
}

impl xynthex_gateway::hub::VenueOutputs for Out {
    fn venue_output(&self) -> &VenueOutput {
        &self.0
    }
}

/// The venue as the loop's core, with the parity metrics taken at each
/// collateral view.
pub struct Core {
    /// The venue.
    pub venue: Venue,
    metrics: Option<(GateParams, Vec<StrikeTerms>, ParityReport)>,
    expiry: SimTime,
    forward: Option<Decimal>,
    zero_sum_broken: Option<u64>,
}

impl CoreMachine<VenueInput> for Core {
    type Output = Out;
    fn apply(&mut self, seq: u64, t: SimTime, input: &VenueInput) -> Vec<Out> {
        let out = self.venue.apply(Seq(seq), t, input);
        if self.zero_sum_broken.is_none()
            && self.venue.exchange().ledger().check_zero_sum().is_err()
        {
            self.zero_sum_broken = Some(seq);
        }
        for o in &out {
            if let VenueOutput::Mark(m) = o
                && let Some(f) = m.forward
            {
                self.forward = Some(f.value);
            }
        }
        if matches!(input, VenueInput::Step(VenueStep::Collateral))
            && let Some((params, strikes, report)) = &mut self.metrics
        {
            let views: Vec<_> = out
                .iter()
                .filter_map(|o| match o {
                    VenueOutput::Collateral(v) => Some(*v),
                    _ => None,
                })
                .collect();
            report.sample(
                params,
                t,
                &|id| crate::gate::top(self.venue.exchange().exchange().router(), id),
                strikes,
                self.forward,
                discount(t, self.expiry),
                self.venue.references().index(),
                &views,
            );
        }
        out.into_iter().map(Out).collect()
    }
}

/// The in-memory tape: one line per input and per output.
#[derive(Debug, Default)]
pub struct Tape {
    /// Input lines.
    pub inputs: Lines,
    /// Output lines.
    pub outputs: Lines,
    /// The outputs in `xenc`, with their input's sequence: what the tape
    /// stores and hashes.
    pub encoded: Vec<(u64, Vec<u8>)>,
    /// The inputs themselves, with their sequence and key, for the replay
    /// oracle.
    pub recorded: Vec<Recorded>,
    /// The results it was sealed with.
    pub sealed: Option<RunResults>,
}

impl InputTape<VenueInput, Out> for Tape {
    type Error = std::convert::Infallible;
    fn append_input(
        &mut self,
        seq: u64,
        key: OrderKey,
        input: &VenueInput,
    ) -> Result<(), Self::Error> {
        self.inputs.push(format!(
            "{seq} {} {} {} {input:?}",
            key.t.0, key.class, key.sub
        ));
        self.recorded.push(Recorded {
            seq,
            key,
            input: input.clone(),
        });
        Ok(())
    }
    fn append_outputs(&mut self, seq: u64, outputs: &[Out]) -> Result<(), Self::Error> {
        for (n, o) in outputs.iter().enumerate() {
            self.outputs.push(format!("{seq} {n} {:?}", o.0));
            self.encoded
                .push((seq, to_bytes(&Stable(&o.0)).expect("an output encodes")));
        }
        Ok(())
    }
    fn seal(&mut self, results: &RunResults) -> Result<(), Self::Error> {
        self.sealed = Some(*results);
        Ok(())
    }
}

/// The driver side of R-M2.
pub struct Rm2Hooks {
    pub(crate) end: SimTime,
    expiry: SimTime,
    fundamental: xynthex_driver::fundamental::LiveFundamental<
        (SimTime, xynthex_core::outputs::Trade),
        Option<xynthex_driver::fundamental::LinearImpactTerm>,
    >,
    pub(crate) feed: Feed,
    reports: ReportRouter,
    listings: Vec<(ValidatedSpec, Ticks)>,
    ids: Vec<InstrumentId>,
    mm: MarketMaker,
    mm_slot: AgentSlot,
    arb: Option<(Arbitrageur, AgentSlot)>,
    rel: Option<(RelationArbitrageur, AgentSlot)>,
    /// The listed instruments, kept for the relation arbitrageur: its
    /// listings at the start and the instruments an expiry settles.
    rel_specs: Vec<ValidatedSpec>,
    noise: Option<(crate::noise::Noise, AgentSlot)>,
    index: Decimal,
    md_latency: SimDuration,
    funding: SimDuration,
    /// The arbitrageur's packages started.
    pub packages: u64,
    /// A due list at the last 2.8: 2.9 is scheduled at the same instant.
    liquidation_due: bool,
    /// The declared external feeds' schedules.
    external: Vec<xynthex_driver::external::ExternalFeed>,
}

const SEC: SimDuration = SimDuration(1_000_000_000);

impl Rm2Hooks {
    pub(crate) fn new(cfg: &Rm2Config) -> Self {
        let specs = specs(cfg);
        let ids: Vec<InstrumentId> = specs.iter().map(|s| s.spec().id).collect();
        let fundamental = FundamentalSource::new(
            fundamental_params(),
            T0,
            cfg.step,
            cfg.seed,
            FUNDAMENTAL_STREAM,
        )
        .expect("fundamental");
        // The live adapter (ADR 0017 section 2): with `exogenous` it adds no
        // term, so the path is that of the plain source.
        let mut fundamental = xynthex_driver::fundamental::LiveFundamental::new(
            fundamental,
            cfg.feedback
                .term()
                .expect("feedback: validated with the configuration"),
        );
        // R-M2 lists its declared set through the listing step, which emits
        // no `Listed` output: the term counts the declared specs from the
        // start.
        if let Some(term) = fundamental.term_mut() {
            for spec in &specs {
                term.list(spec);
            }
        }
        let ms = |n| SimDuration::from_millis(n).expect("ms");
        let k = constants();
        let inbound = k.inbound_latency;
        let feed = Feed::new(
            1,
            ids.iter().copied(),
            Conflation::EveryDelta,
            k.feed_latency,
            cfg.seed,
        )
        .expect("feed");
        let reports = ReportRouter::new(k.report_latency.iter().copied(), cfg.seed).with_accounts(
            [MM, ARB, NOISE]
                .into_iter()
                .chain(cfg.relation_arb.is_some().then_some(RELARB))
                .map(|a| (a, AgentId(a.get()))),
        );
        // The future's quotes lean with inventory (2 % at 1000 lots), so
        // the noise trader's flow moves them off parity with the options.
        let quote = |s: &ValidatedSpec| {
            let future = matches!(s.spec().kind, InstrumentKind::Future);
            QuoteParams {
                instrument: s.spec().id,
                tick: s.spec().tick,
                size: if future { Lots(100) } else { Lots(10) },
                half_spread: Decimal::new(5, 3),
                skew: if future {
                    Decimal::new(2, 2)
                } else {
                    Decimal::new(2, 3)
                },
                limit: if future { 1_000 } else { 10_000 },
                past_limit: 0,
            }
        };
        let mm = MarketMaker::new(specs.iter().map(quote));
        let mm_slot = AgentSlot::new(AgentId(MM.get()), MM, mm.descriptor(), inbound);
        let strikes = strike_terms(cfg, &specs);
        let arb = cfg.arbitrageur.then(|| {
            let a = Arbitrageur::new(ArbParams {
                tau: cfg.tau,
                package: Decimal::ONE,
                deadline: ms(500),
                strikes,
            });
            let slot = AgentSlot::new(AgentId(ARB.get()), ARB, a.descriptor(), inbound);
            (a, slot)
        });
        let rel = cfg.relation_arb.as_ref().map(|p| {
            let a = RelationArbitrageur::new(p.clone());
            let slot = AgentSlot::new(AgentId(RELARB.get()), RELARB, a.descriptor(), inbound);
            (a, slot)
        });
        let noise = (cfg.noise_every > 0).then(|| {
            let slot = AgentSlot::new(AgentId(NOISE.get()), NOISE, noise_descriptor(), inbound);
            (
                crate::noise::Noise::new(cfg.seed, NOISE.get(), FUT, cfg.noise_every, 200),
                slot,
            )
        });
        Self {
            end: SimTime(cfg.duration.0),
            expiry: SimTime(cfg.expiry.0),
            fundamental,
            feed,
            reports,
            listings: listings(cfg),
            ids,
            mm,
            mm_slot,
            arb,
            rel_specs: if cfg.relation_arb.is_some() {
                specs.clone()
            } else {
                Vec::new()
            },
            rel,
            noise,
            index: dec(100),
            md_latency: k.marks_latency,
            funding: cfg.funding,
            packages: 0,
            liquidation_due: false,
            external: cfg
                .external_feeds
                .iter()
                .map(|f| xynthex_driver::external::ExternalFeed::new(f, cfg.seed))
                .collect(),
        }
    }

    fn arm(
        &self,
        cx: &mut CalendarCx<'_, Control, Arrival, Delivery>,
        t: SimTime,
        slot: Slot,
    ) -> Result<(), ScheduleError> {
        if t > self.end {
            return Ok(());
        }
        match slot {
            Slot::Fundamental => cx.reserve_fundamental(t).map(|_| ()),
            Slot::System(step) => cx.reserve_system(t, step).map(|_| ()),
            _ => Ok(()),
        }
    }
}

fn step_of(step: SystemStep) -> VenueStep {
    match step {
        SystemStep::Index => VenueStep::Index,
        SystemStep::Twap => VenueStep::Fixings,
        SystemStep::Marks => VenueStep::Marks,
        SystemStep::PremiumSample => VenueStep::PremiumSample,
        SystemStep::Funding => VenueStep::Funding,
        SystemStep::Expiry => VenueStep::Expiry,
        SystemStep::Listing => VenueStep::Listing(Vec::new()),
        SystemStep::Collateral => VenueStep::Collateral,
        SystemStep::Liquidation => VenueStep::Liquidation,
    }
}

impl Hooks<Control, Arrival, Delivery, Out> for Rm2Hooks {
    type Input = VenueInput;

    fn assemble(&mut self, key: OrderKey, event: CoreEvent<Control, Arrival>) -> VenueInput {
        match event {
            CoreEvent::Control(control) => control.input(),
            CoreEvent::Fundamental => match self.fundamental.advance() {
                Ok(update) => VenueInput::Fundamental(update.value),
                // A kernel failure becomes a fatal output of the index step.
                Err(_) => VenueInput::Fundamental(Decimal::ZERO),
            },
            CoreEvent::System(SystemStep::Listing) => {
                VenueInput::Step(VenueStep::Listing(std::mem::take(&mut self.listings)))
            }
            CoreEvent::System(step) => {
                let _ = key;
                VenueInput::Step(step_of(step))
            }
            CoreEvent::Arrival(arrival) => arrival.input(),
        }
    }

    fn route(
        &mut self,
        cx: &mut RouteCx<'_, Control, Arrival, Delivery>,
        key: OrderKey,
        outputs: &[Out],
    ) -> Result<(), ScheduleError> {
        let t = key.t;
        let seq = cx.seq();
        // The committed trades of this input, for the window of the next
        // fundamental step (ADR 0017 section 2), as the R-FULL host does.
        self.fundamental
            .observe(outputs.iter().filter_map(|o| match &o.0 {
                VenueOutput::Core(xynthex_core::outputs::CoreOutput::Trade(trade)) => {
                    Some((t, *trade))
                }
                _ => None,
            }));
        for feed in &mut self.external {
            let id = feed.id();
            if let Some(release) = feed
                .on_outputs(t, seq, outputs.iter().map(|o| &o.0))
                .map_err(|_| ScheduleError::FeedOverflow { feed: id, t })?
            {
                cx.push_delivery(
                    release,
                    Delivery::FeedRelease {
                        feed: id,
                        at: release,
                    },
                )?;
            }
        }
        let orders: Vec<Order> = outputs
            .iter()
            .filter_map(|o| match &o.0 {
                VenueOutput::Core(c) => Some(c.clone()),
                _ => None,
            })
            .collect();
        let marks: Vec<MarkEvent> = outputs
            .iter()
            .filter_map(|o| match &o.0 {
                VenueOutput::Mark(m) => Some(*m),
                _ => None,
            })
            .collect();
        let mut notes = Vec::new();
        for o in outputs {
            match &o.0 {
                VenueOutput::Funding(f) if self.rel.is_some() => notes.push(RelEvent::Funding {
                    rate: f.rate,
                    mark: f.mark,
                }),
                VenueOutput::Expiry(e) if self.rel.is_some() => notes.extend(
                    self.rel_specs
                        .iter()
                        .filter(|s| s.spec().dated.is_some_and(|d| d.expiry == e.expiry))
                        .map(|s| RelEvent::Expired(s.spec().id)),
                ),
                VenueOutput::Index(i) => self.index = i.value,
                VenueOutput::Liquidation(LiquidationRecord::Due(_)) => self.liquidation_due = true,
                _ => {}
            }
        }
        if !notes.is_empty() {
            let at = t
                .checked_add(self.md_latency)
                .map_err(|_| ScheduleError::TimeExhausted { now: t })?;
            cx.push_delivery(at, Delivery::Relation(notes))?;
        }
        if !marks.is_empty() {
            let at = t
                .checked_add(self.md_latency)
                .map_err(|_| ScheduleError::TimeExhausted { now: t })?;
            cx.push_delivery(at, Delivery::Marks(marks))?;
        }
        if let Some((at, msg)) = self
            .feed
            .on_outputs(t, &orders)
            .map_err(|_| ScheduleError::TimeExhausted { now: t })?
        {
            cx.push_delivery(at, Delivery::Feed(msg, self.index))?;
        }
        for (agent, at, report) in self
            .reports
            .on_outputs(t, &orders)
            .map_err(|_| ScheduleError::TimeExhausted { now: t })?
        {
            cx.push_delivery(at, Delivery::Report(agent, report))?;
        }
        Ok(())
    }

    fn on_dispatched(
        &mut self,
        cx: &mut CalendarCx<'_, Control, Arrival, Delivery>,
        key: OrderKey,
    ) -> Result<(), ScheduleError> {
        // A due list at 2.8 schedules 2.9 at the same instant (ADR 0014).
        if std::mem::take(&mut self.liquidation_due) {
            cx.reserve_system(key.t, SystemStep::Liquidation)?;
        }
        let Some(slot) = Slot::from_key(key.class, key.sub) else {
            return Ok(());
        };
        let next = |d: SimDuration| {
            key.t
                .checked_add(d)
                .map_err(|_| ScheduleError::TimeExhausted { now: key.t })
        };
        match slot {
            Slot::Fundamental => {
                let at = self.fundamental.next_time();
                self.arm(cx, at, slot)
            }
            Slot::System(SystemStep::Listing) => {
                // t_0: start every calendar.
                self.arm(cx, self.fundamental.next_time(), Slot::Fundamental)?;
                for step in [
                    SystemStep::Index,
                    SystemStep::Twap,
                    SystemStep::Marks,
                    SystemStep::Collateral,
                ] {
                    self.arm(cx, next(SEC)?, Slot::System(step))?;
                }
                self.arm(
                    cx,
                    next(SimDuration::from_millis(60_000).unwrap_or(SEC))?,
                    Slot::System(SystemStep::PremiumSample),
                )?;
                self.arm(cx, next(self.funding)?, Slot::System(SystemStep::Funding))?;
                self.arm(cx, self.expiry, Slot::System(SystemStep::Expiry))
            }
            Slot::System(
                step @ (SystemStep::Index
                | SystemStep::Twap
                | SystemStep::Marks
                | SystemStep::Collateral),
            ) => self.arm(cx, next(SEC)?, Slot::System(step)),
            Slot::System(SystemStep::PremiumSample) => self.arm(
                cx,
                next(SimDuration::from_millis(60_000).unwrap_or(SEC))?,
                slot,
            ),
            Slot::System(SystemStep::Funding) => self.arm(cx, next(self.funding)?, slot),
            _ => Ok(()),
        }
    }

    fn release_of(&self, delivery: &Delivery) -> Option<(u32, u64)> {
        match delivery {
            Delivery::FeedRelease { feed, at } => self
                .external
                .iter()
                .find(|f| f.id() == *feed)
                .and_then(|f| f.release_seq(*at))
                .map(|seq| (*feed, seq)),
            _ => None,
        }
    }

    fn on_delivery(
        &mut self,
        cx: &mut AgentCx<'_, Control, Arrival, Delivery>,
        _key: OrderKey,
        delivery: Delivery,
    ) -> Result<(), ScheduleError> {
        match delivery {
            Delivery::FeedRelease { feed, at } => {
                if let Some(f) = self.external.iter_mut().find(|f| f.id() == feed) {
                    f.released(at);
                }
            }
            // Served by the lockstep hooks, which never pass it on.
            Delivery::Decide(_) | Delivery::AccountFunding(..) => {}
            Delivery::Start => {
                if let Some((rel, slot)) = &mut self.rel {
                    let k = constants();
                    let mut api = AgentApi::new(slot, cx);
                    for spec in &self.rel_specs {
                        let taker_bps = fees(&k, spec).taker_bps;
                        rel.on_event(
                            &mut api,
                            &RelEvent::Listed {
                                spec: spec.clone(),
                                taker_bps,
                            },
                        );
                    }
                }
            }
            Delivery::Relation(notes) => {
                if let Some((rel, slot)) = &mut self.rel {
                    let mut api = AgentApi::new(slot, cx);
                    for n in &notes {
                        rel.on_event(&mut api, n);
                    }
                }
            }
            Delivery::Marks(marks) => {
                {
                    let mut api = AgentApi::new(&mut self.mm_slot, cx);
                    for m in &marks {
                        self.mm.on_event(
                            &mut api,
                            &MmEvent::Mark {
                                instrument: m.instrument,
                                value: m.value,
                            },
                        );
                    }
                }
                // The noise trader wakes with each second's marks.
                if let Some((noise, slot)) = &mut self.noise {
                    let mut api = AgentApi::new(slot, cx);
                    noise.wake(&mut api);
                }
            }
            Delivery::Feed(msg, index) => {
                self.feed.deliver(&msg);
                if let Some((arb, slot)) = &mut self.arb {
                    let now = cx.now();
                    let tops: BTreeMap<InstrumentId, BookTop> = self
                        .ids
                        .iter()
                        .copied()
                        .map(|id| {
                            let top = self.feed.top(id);
                            (
                                id,
                                BookTop {
                                    bid: top.bid,
                                    ask: top.ask,
                                },
                            )
                        })
                        .collect();
                    let discount = discount(now, self.expiry);
                    let mut api = AgentApi::new(slot, cx);
                    arb.on_event(
                        &mut api,
                        &ArbEvent::Market {
                            t: now,
                            tops,
                            discount,
                            // The index travels with its feed batch, so tops
                            // and index share one as-of.
                            index,
                        },
                    );
                    self.packages = arb.started();
                }
                if let Some((rel, slot)) = &mut self.rel {
                    let now = cx.now();
                    let tops: BTreeMap<InstrumentId, BookTop> = self
                        .ids
                        .iter()
                        .copied()
                        .map(|id| {
                            let top = self.feed.top(id);
                            (
                                id,
                                BookTop {
                                    bid: top.bid,
                                    ask: top.ask,
                                },
                            )
                        })
                        .collect();
                    let discounts = BTreeMap::from([(self.expiry, discount(now, self.expiry))]);
                    let mut api = AgentApi::new(slot, cx);
                    rel.on_event(
                        &mut api,
                        &RelEvent::Market {
                            t: now,
                            tops,
                            discounts,
                            index,
                        },
                    );
                }
            }
            Delivery::Report(agent, report) => {
                if agent == self.mm_slot.agent {
                    let mut api = AgentApi::new(&mut self.mm_slot, cx);
                    self.mm.on_event(&mut api, &MmEvent::Report(report));
                } else if let Some((rel, slot)) =
                    self.rel.as_mut().filter(|(_, slot)| slot.agent == agent)
                {
                    let mut api = AgentApi::new(slot, cx);
                    rel.on_event(&mut api, &RelEvent::Report(report));
                } else if let Some((arb, slot)) = &mut self.arb {
                    let mut api = AgentApi::new(slot, cx);
                    arb.on_event(&mut api, &ArbEvent::Report(report));
                }
            }
        }
        Ok(())
    }
}

/// What a run left.
pub struct Rm2Run {
    /// The tape.
    pub tape: Tape,
    /// The venue after the run.
    pub venue: Venue,
    /// The arbitrageur's packages started.
    pub packages: u64,
    /// The arbitrageur's packages with a fill on each leg.
    pub executed: u64,
    /// The parity metrics.
    pub report: ParityReport,
    /// The arbitrageur's state at the end: stuck, and its residual.
    pub arb_end: (bool, [u64; 3]),
    /// The first input after which an asset's balances did not sum to zero.
    pub zero_sum_broken: Option<u64>,
    /// The relation arbitrageur at the end, if it ran: its package
    /// records and executions per relation.
    pub relation_arb: Option<RelationArbitrageur>,
    /// Its executions per relation, for the gate run; `None` when it is off.
    pub relations: Option<crate::gate::RelationReport>,
    /// True if the run was started with an ingress queue
    /// ([`run_with_ingress`]): its manifest records tier `External` and
    /// external participants, whether or not an item arrived
    /// (`docs/design/gateway.md` 3.5; CORE 10.2).
    pub ingress: bool,
}

/// The arbitrageur's least free collateral for one package, in cash
/// quanta (X-M2 6.1): R-M2's, also used by the R-FULL family's chains.
pub const PACKAGE_IM: i128 = 50_000_000;

/// The gate parameters of a run of `cfg`. `q_min` is one package of
/// 1 XYZ on each leg: 10 option lots at `M = 0.1`, 100 future lots at
/// `M = 0.01` (DES-METRICS 6, X-M6 plan D11); [`checked_gate_params`]
/// checks it against the run's legs.
#[must_use]
pub fn gate_params(cfg: &Rm2Config) -> GateParams {
    GateParams {
        warm_until: SimTime::from_millis(60_000).expect("1 min"),
        window_opens: SimTime(cfg.expiry.0.saturating_sub(cfg.window.0)),
        q_min_option: Lots(10),
        q_min_future: Lots(100),
        tau: cfg.tau,
        l_max: 30,
        c_min: Decimal::new(5, 1),
        n_app: 1,
        n_exec: 1,
        arbitrageur: ARB,
        package_im: PACKAGE_IM,
        package: Decimal::ONE,
    }
}

/// [`gate_params`] checked against the legs of `cfg` (DES-METRICS 6):
/// a run whose `q_min` does not cover one package on every leg is refused.
///
/// # Errors
///
/// The [`xynthex_metrics::parity::GateParamsError`] of the check.
pub fn checked_gate_params(
    cfg: &Rm2Config,
) -> Result<GateParams, xynthex_metrics::parity::GateParamsError> {
    gate_params(cfg).checked(&strike_terms(cfg, &specs(cfg)))
}

/// One recorded input: its dispatch sequence, its order key and the input.
#[derive(Debug, Clone, PartialEq)]
pub struct Recorded {
    /// The dispatch sequence.
    pub seq: u64,
    /// The order key it was dispatched at.
    pub key: OrderKey,
    /// The input.
    pub input: VenueInput,
}

/// Why a recorded input sequence cannot be replayed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplayError {
    /// A sequence number is not the one after the previous.
    Gap {
        /// The sequence expected.
        expected: u64,
        /// The sequence found.
        found: u64,
    },
    /// A key is not after the previous key in `(t, class, sub)` order.
    OutOfOrder {
        /// The input's sequence.
        seq: u64,
    },
    /// The key's `(class, sub)` is not the row of its input.
    WrongRow {
        /// The input's sequence.
        seq: u64,
    },
    /// An input follows the stop or a fatal output.
    AfterEnd {
        /// The input's sequence.
        seq: u64,
    },
    /// The external accounts a test declared are refused by the venue.
    External {
        /// The refused field.
        field: &'static str,
    },
    /// The book clock refused the input's time.
    Clock {
        /// The input's sequence.
        seq: u64,
    },
    /// An output does not encode.
    Encoding {
        /// The input's sequence.
        seq: u64,
    },
    /// An asset's balances do not sum to zero after the input.
    ZeroSum {
        /// The input's sequence.
        seq: u64,
    },
    /// A 2.9 input without a due list at the 2.8 input just before it, or
    /// a due list not followed by 2.9 at the same instant (CORE 7.2,
    /// ADR 0014 section 2).
    Liquidation {
        /// The input's sequence.
        seq: u64,
    },
}

/// The sequence checks of CORE 10.3 step 3 that need no outputs:
/// contiguous seqs, keys in `(t, class, sub)` order, each key's row
/// matching its input, and nothing after a stop. The R-FULL directory
/// replay runs them before it applies anything, so
/// a session input taped on the wrong row is refused there too.
///
/// # Errors
///
/// The [`ReplayError`] of the first input that breaks the sequence.
pub fn check_sequence<'a>(
    recorded: impl IntoIterator<Item = (u64, OrderKey, &'a VenueInput)>,
) -> Result<(), ReplayError> {
    let mut prev: Option<(u64, (SimTime, u8, u8))> = None;
    let mut ended = false;
    for (seq, key, input) in recorded {
        if ended {
            return Err(ReplayError::AfterEnd { seq });
        }
        let row = (key.t, key.class, key.sub);
        if let Some((p, prow)) = prev {
            let expected = p.checked_add(1).ok_or(ReplayError::Gap {
                expected: p,
                found: seq,
            })?;
            if seq != expected {
                return Err(ReplayError::Gap {
                    expected,
                    found: seq,
                });
            }
            if row < prow {
                return Err(ReplayError::OutOfOrder { seq });
            }
        }
        if (key.class, key.sub) != row_of(input) {
            return Err(ReplayError::WrongRow { seq });
        }
        prev = Some((seq, row));
        ended = matches!(input, VenueInput::Stop);
    }
    Ok(())
}

/// The `(class, sub)` row of the CORE 2.2 table that `input` belongs to.
const fn row_of(input: &VenueInput) -> (u8, u8) {
    match input {
        VenueInput::Stop
        | VenueInput::SpeedChange(_)
        | VenueInput::SessionOpen(_)
        | VenueInput::AccountAdjust(_)
        | VenueInput::AccountOpen(_) => (0, 0),
        VenueInput::Fundamental(_) => (1, 0),
        VenueInput::Step(step) => {
            let system = match step {
                VenueStep::Index => SystemStep::Index,
                VenueStep::Fixings => SystemStep::Twap,
                VenueStep::Marks => SystemStep::Marks,
                VenueStep::PremiumSample => SystemStep::PremiumSample,
                VenueStep::Funding => SystemStep::Funding,
                VenueStep::Expiry => SystemStep::Expiry,
                VenueStep::Listing(_) | VenueStep::GridListing | VenueStep::GridLifecycle => {
                    SystemStep::Listing
                }
                VenueStep::Collateral => SystemStep::Collateral,
                VenueStep::Liquidation => SystemStep::Liquidation,
            };
            (2, system.sub())
        }
        VenueInput::Order(_)
        | VenueInput::Trigger(_)
        | VenueInput::SessionClose(_)
        | VenueInput::PositionMode(_) => (3, 0),
    }
}

/// The replay oracle (plan section 6 item 4, in memory): applies the
/// recorded inputs to a fresh venue of `cfg`, with no agent, no feed and no
/// calendar, and returns its output lines.
///
/// It checks the sequence first: contiguous sequence numbers, keys in
/// `(t, class, sub)` order, each key's class and sub-step matching its input, and
/// nothing after the stop or a fatal output (CORE 2.3, 10.3.3).
///
/// # Errors
///
/// A [`ReplayError`] at the first input that breaks the sequence.
pub fn replay(cfg: &Rm2Config, recorded: &[Recorded]) -> Result<Lines, ReplayError> {
    replay_venue(cfg, recorded).map(|(lines, _, _)| lines)
}

/// The output lines, the encoded outputs and the venue of a replay.
pub type Replayed = (Lines, Vec<(u64, Vec<u8>)>, Venue);

/// As [`replay`], also returning the encoded outputs and the venue after the last input.
///
/// # Errors
///
/// As [`replay`].
pub fn replay_venue(cfg: &Rm2Config, recorded: &[Recorded]) -> Result<Replayed, ReplayError> {
    replay_venue_paced(cfg, recorded, &mut Afap)
}

/// As [`replay_venue`], waiting on `mode` before each input.
///
/// # Errors
///
/// As [`replay`].
pub fn replay_venue_paced<W: ClockMode>(
    cfg: &Rm2Config,
    recorded: &[Recorded],
    mode: &mut W,
) -> Result<Replayed, ReplayError> {
    replay_inner(
        cfg,
        recorded,
        mode,
        &[],
        |ledger, _| ledger.check_zero_sum().is_ok(),
        &mut |_, _| {},
    )
}

/// As [`replay_venue`], on a venue with the external accounts `external`
/// declared, each with its session limit (XM4-07a). The manifest
/// declaration of external accounts is XM4-07b's; until then a test
/// declares them here.
///
/// # Errors
///
/// As [`replay`].
pub fn replay_venue_external(
    cfg: &Rm2Config,
    recorded: &[Recorded],
    external: &[(AccountId, u32)],
) -> Result<Replayed, ReplayError> {
    replay_inner(
        cfg,
        recorded,
        &mut Afap,
        external,
        |ledger, _| ledger.check_zero_sum().is_ok(),
        &mut |_, _| {},
    )
}

/// As [`replay_venue`], with `balanced` as the check after each input. A
/// correct ledger cannot fail the real check, so a test passes its own to
/// reach the error path.
///
/// # Errors
///
/// As [`replay`], and [`ReplayError::ZeroSum`] when `balanced` is false.
pub fn replay_venue_checked(
    cfg: &Rm2Config,
    recorded: &[Recorded],
    balanced: impl Fn(&Ledger, u64) -> bool,
) -> Result<Replayed, ReplayError> {
    replay_inner(cfg, recorded, &mut Afap, &[], balanced, &mut |_, _| {})
}

/// The outputs of each recorded input, in order, from a replay on a fresh
/// venue: what `outputs.xt` holds, as values, for `xynthex-metrics`
/// (XM5-13). An input after the stop has no outputs.
///
/// # Errors
///
/// As [`replay`].
pub fn replay_outputs(
    cfg: &Rm2Config,
    recorded: &[Recorded],
) -> Result<Vec<Vec<VenueOutput>>, ReplayError> {
    let mut all: Vec<Vec<VenueOutput>> = vec![Vec::new(); recorded.len()];
    let first = recorded.first().map_or(0, |r| r.seq);
    replay_inner(
        cfg,
        recorded,
        &mut Afap,
        &[],
        |ledger, _| ledger.check_zero_sum().is_ok(),
        &mut |seq, outputs| {
            if let Some(slot) = usize::try_from(seq - first)
                .ok()
                .and_then(|i| all.get_mut(i))
            {
                *slot = outputs.to_vec();
            }
        },
    )?;
    Ok(all)
}

/// The parity chain of a run of `cfg` for `xynthex-metrics`: the gate
/// parameters, the strike terms and the discount factor of the manifest
/// rate.
///
/// # Panics
///
/// If [`checked_gate_params`] refuses `cfg`; R-M2's constants pass it.
#[must_use]
pub fn parity_chain(cfg: &Rm2Config) -> (GateParams, Vec<StrikeTerms>, SimTime) {
    (
        checked_gate_params(cfg).expect("q_min covers one package per leg"),
        strike_terms(cfg, &specs(cfg)),
        SimTime(cfg.expiry.0),
    )
}

/// The one option chain of an R-M2 run, gated (DES-METRICS 6).
///
/// # Errors
///
/// The [`xynthex_metrics::parity::GateParamsError`] of
/// [`checked_gate_params`].
pub fn parity_chains(
    cfg: &Rm2Config,
) -> Result<Vec<xynthex_metrics::tape::ParityChain>, xynthex_metrics::parity::GateParamsError> {
    let params = checked_gate_params(cfg)?;
    let strikes = strike_terms(cfg, &specs(cfg));
    Ok(vec![xynthex_metrics::tape::ParityChain {
        expiry: SimTime(cfg.expiry.0),
        gated: true,
        listed_at: vec![SimTime(0); strikes.len()],
        params,
        strikes,
        discount,
    }])
}

/// The reference price intervals of an R-M2 run: `D_max` of its lanes
/// (DES-METRICS 4).
#[must_use]
pub fn reference_intervals(cfg: &Rm2Config) -> xynthex_metrics::pnl::Intervals {
    let r = reference_params(cfg);
    xynthex_metrics::pnl::Intervals {
        index: r.index_interval.0,
        mark: r.mark_interval.0,
        option_mark: r.option_mark_interval.0,
    }
}

/// `D(t, T)` at the manifest rate.
#[must_use]
pub fn discount_factor(t: SimTime, expiry: SimTime) -> Decimal {
    discount(t, expiry)
}

fn replay_inner<W: ClockMode>(
    cfg: &Rm2Config,
    recorded: &[Recorded],
    mode: &mut W,
    external: &[(AccountId, u32)],
    balanced: impl Fn(&Ledger, u64) -> bool,
    sink: &mut dyn FnMut(u64, &[VenueOutput]),
) -> Result<Replayed, ReplayError> {
    let (venue, mut setter) = venue(cfg);
    // A test may override the configuration's declaration; empty keeps it.
    let mut venue = if external.is_empty() {
        venue
    } else {
        venue
            .with_external_accounts(external.iter().copied())
            .map_err(|field| ReplayError::External { field })?
    };
    let mut out = Vec::new();
    let mut encoded = Vec::new();
    let mut prev: Option<(u64, (SimTime, u8, u8))> = None;
    let mut ended = false;
    // The instant of a due list not yet followed by its 2.9 input.
    let mut due: Option<SimTime> = None;
    mode.start();
    for r in recorded {
        let seq = r.seq;
        let row = (r.key.t, r.key.class, r.key.sub);
        if ended {
            return Err(ReplayError::AfterEnd { seq });
        }
        let liquidation = matches!(r.input, VenueInput::Step(VenueStep::Liquidation));
        if liquidation != due.is_some_and(|t| t == r.key.t) || (due.is_some() && !liquidation) {
            return Err(ReplayError::Liquidation { seq });
        }
        due = None;
        if let Some((p, prow)) = prev {
            let expected = p.checked_add(1).ok_or(ReplayError::Gap {
                expected: p,
                found: seq,
            })?;
            if seq != expected {
                return Err(ReplayError::Gap {
                    expected,
                    found: seq,
                });
            }
            if row < prow {
                return Err(ReplayError::OutOfOrder { seq });
            }
        }
        if (r.key.class, r.key.sub) != row_of(&r.input) {
            return Err(ReplayError::WrongRow { seq });
        }
        prev = Some((seq, row));
        if matches!(r.input, VenueInput::Stop) {
            ended = true;
            continue;
        }
        let _ = mode.wait_until(r.key.t);
        if setter.set(r.key.t).is_err() {
            return Err(ReplayError::Clock { seq });
        }
        let outputs = venue.apply(Seq(seq), r.key.t, &r.input);
        // CORE 4.3: a taped speed change re-anchors a paced replay; under
        // AFAP it waits for nothing. A factor outside the range cannot have
        // been admitted, so it only stays in the record.
        if let VenueInput::SpeedChange(k) = r.input
            && let Ok(k) = Speed::new(k)
        {
            mode.on_speed_change(k);
        }
        if !balanced(venue.exchange().ledger(), seq) {
            return Err(ReplayError::ZeroSum { seq });
        }
        sink(seq, &outputs);
        ended = outputs.iter().any(VenueOutput::is_fatal);
        if outputs
            .iter()
            .any(|o| matches!(o, VenueOutput::Liquidation(LiquidationRecord::Due(_))))
        {
            due = Some(r.key.t);
        }
        for (n, o) in outputs.iter().enumerate() {
            out.push(format!("{seq} {n} {o:?}"));
            encoded.push((
                seq,
                to_bytes(&Stable(o)).map_err(|_| ReplayError::Encoding { seq })?,
            ));
        }
    }
    mode.on_seal();
    Ok((out, encoded, venue))
}

/// The first instant of a run.
pub const START: SimTime = T0;

/// The listing input of a run of `cfg`.
#[must_use]
pub fn listings(cfg: &Rm2Config) -> Vec<(ValidatedSpec, Ticks)> {
    specs(cfg).into_iter().map(|s| (s, Ticks(1_000))).collect()
}

/// Runs R-M2 to its end, as fast as possible.
///
/// # Panics
///
/// If a fixed part of the configuration is invalid; a run failure is in
/// the tape's results.
#[must_use]
pub fn run(cfg: &Rm2Config) -> Rm2Run {
    run_with_mode(cfg, &mut Afap)
}

/// As [`run`], under the clock mode `mode`.
pub fn run_with_mode<W: ClockMode>(cfg: &Rm2Config, mode: &mut W) -> Rm2Run {
    run_inner(cfg, false, |d, h, c, t, s| {
        let _ = d.run(h, c, t, s, mode);
    })
}

/// As [`run_with_mode`], sending `hub` the driver's hub notices after each
/// input and at the seal (`docs/design/gateway.md` 6.1; XM4-09). Nothing
/// the hub does reaches the tape.
pub fn run_with_hub<W: ClockMode, B: xynthex_driver::scheduler::HubSink<Out>>(
    cfg: &Rm2Config,
    mode: &mut W,
    hub: &mut B,
) -> Rm2Run {
    run_inner(cfg, false, |d, h, c, t, s| {
        let _ = d.run_with_hub(h, c, t, s, mode, hub);
    })
}

/// As [`run_with_mode`], draining `ingress` before each peek
/// (`docs/design/gateway.md` 4.2): the operator's stop and speed changes
/// reach the venue as taped class 0 inputs. With an open ingress the run
/// ends only by a stop: the scheduled one at the end, or the operator's.
pub fn run_with_ingress<W: IngressClock, P: IngressPort<Control, Arrival, Delivery>>(
    cfg: &Rm2Config,
    mode: &mut W,
    ingress: &mut P,
) -> Rm2Run {
    run_inner(cfg, true, |d, h, c, t, s| {
        let _ = d.run_with_ingress(h, c, t, s, mode, ingress);
    })
}

/// As [`run_with_ingress`], sending `hub` the driver's hub notices
/// (`docs/design/gateway.md` 6.1): the shape of a
/// `serve` run, where the gateway's registry makes the session handles and
/// its hub routes the reports. Nothing the hub does reaches the tape.
pub fn run_with_ingress_and_hub<
    W: IngressClock,
    P: IngressPort<Control, Arrival, Delivery>,
    B: xynthex_driver::scheduler::HubSink<Out>,
>(
    cfg: &Rm2Config,
    mode: &mut W,
    ingress: &mut P,
    hub: &mut B,
) -> Rm2Run {
    run_inner(cfg, true, |d, h, c, t, s| {
        let _ = d.run_with_ingress_and_hub(h, c, t, s, mode, ingress, hub);
    })
}

/// As [`run_with_ingress`], refusing a configuration [`Rm2Config::validate`]
/// refuses with its field instead of panicking: the
/// path a live session run takes.
///
/// # Errors
///
/// The name of the first field out of range.
pub fn try_run_with_ingress<W: IngressClock, P: IngressPort<Control, Arrival, Delivery>>(
    cfg: &Rm2Config,
    mode: &mut W,
    ingress: &mut P,
) -> Result<Rm2Run, &'static str> {
    cfg.validate()?;
    Ok(run_with_ingress(cfg, mode, ingress))
}

/// As [`run_with_mode`], refusing an invalid configuration with its field.
///
/// # Errors
///
/// The name of the first field out of range.
pub fn try_run_with_mode<W: ClockMode>(
    cfg: &Rm2Config,
    mode: &mut W,
) -> Result<Rm2Run, &'static str> {
    cfg.validate()?;
    Ok(run_with_mode(cfg, mode))
}

fn run_inner(
    cfg: &Rm2Config,
    ingress: bool,
    go: impl FnOnce(
        Dispatcher<Control, Arrival, Delivery>,
        &mut Rm2Hooks,
        &mut Core,
        &mut Tape,
        &mut BookClockSetter,
    ),
) -> Rm2Run {
    // Validated first, as R-FULL's runner does: an
    // invalid declaration stops here with its field, not inside a
    // constructor.
    if let Err(field) = cfg.validate() {
        panic!("an invalid R-M2 configuration: {field}");
    }
    // A controlled agent runs only in lockstep ([`crate::lockstep`]).
    assert!(
        cfg.controlled.is_none(),
        "a controlled agent runs only in lockstep"
    );
    let mut hooks = Rm2Hooks::new(cfg);
    let mut queue: EventQueue<Control, Arrival, Delivery> = EventQueue::new();
    queue
        .reserve_system(T0, SystemStep::Listing)
        .expect("listing");
    // CORE 2.3: the run ends with a stop at its end instant, class 0.
    queue
        .push_control(SimTime(cfg.duration.0), Control::Stop)
        .expect("stop");
    queue.push_delivery(T0, Delivery::Start).expect("start");
    let limits = Limits {
        class4_per_instant: NonZeroU64::new(1_000_000).expect("limit"),
    };
    let (venue, mut setter) = venue(cfg);
    let mut core = Core {
        venue,
        metrics: Some((
            checked_gate_params(cfg).expect("q_min covers one package per leg"),
            strike_terms(cfg, &specs(cfg)),
            ParityReport::default(),
        )),
        expiry: SimTime(cfg.expiry.0),
        forward: None,
        zero_sum_broken: None,
    };
    let mut tape = Tape::default();
    go(
        Dispatcher::new(queue, limits),
        &mut hooks,
        &mut core,
        &mut tape,
        &mut setter,
    );
    let packages = hooks.packages;
    let executed = hooks.arb.as_ref().map_or(0, |(a, _)| a.executed());
    let arb_end = hooks
        .arb
        .as_ref()
        .map_or((false, [0; 3]), |(a, _)| (a.is_stuck(), a.residual()));
    let mut report = core.metrics.map(|(_, _, r)| r).unwrap_or_default();
    if let Some((a, _)) = hooks.arb.as_ref() {
        for (k, n) in a.executed_by_strike() {
            report.strikes.entry(*k).or_default().executions = *n;
        }
    }
    Rm2Run {
        relations: hooks
            .rel
            .as_ref()
            .map(|(a, _)| crate::gate::RelationReport::of(a)),
        relation_arb: hooks.rel.map(|(a, _)| a),
        tape,
        zero_sum_broken: core.zero_sum_broken,
        venue: core.venue,
        packages,
        executed,
        report,
        arb_end,
        ingress,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xynthex_core::exchange::CoreInput;

    /// R-M2's `q_min` covers one package on every leg (DES-METRICS 6).
    #[test]
    fn rm2_q_min_covers_one_package() {
        assert!(checked_gate_params(&Rm2Config::short(7)).is_ok());
    }

    /// Views without two-sided options count in the not-applicable stretch.
    #[test]
    fn empty_books_count_as_not_applicable() {
        let cfg = Rm2Config::short(7);
        let (venue, _) = venue(&cfg);
        let params = gate_params(&cfg);
        let strikes = strike_terms(&cfg, &specs(&cfg));
        let mut report = ParityReport::default();
        for i in 0..3 {
            report.sample(
                &params,
                SimTime(params.warm_until.0 + i),
                &|id| crate::gate::top(venue.exchange().exchange().router(), id),
                &strikes,
                None,
                Decimal::ONE,
                Decimal::ZERO,
                &[],
            );
        }
        for r in report.strikes.values() {
            assert_eq!((r.sampled, r.eligible), (3, 0));
            assert_eq!(r.longest_not_applicable, 3);
        }
        assert!(!report.verdict(&params, 0).passed);
    }

    fn rec(seq: u64, t: u64, class: u8, input: VenueInput) -> Recorded {
        Recorded {
            seq,
            key: OrderKey {
                t: SimTime(t),
                class,
                sub: 0,
                ins: seq,
            },
            input,
        }
    }

    /// The replay refuses a gap, an input after the stop, a class that is
    /// not its input's, and a key before the previous one.
    #[test]
    fn replay_checks_the_sequence() {
        let cfg = Rm2Config::short(7);
        let f = |x: i64| VenueInput::Fundamental(Decimal::from(x));
        assert_eq!(
            replay(&cfg, &[rec(1, 0, 1, f(123)), rec(3, 0, 1, f(456))]),
            Err(ReplayError::Gap {
                expected: 2,
                found: 3
            })
        );
        assert_eq!(
            replay(
                &cfg,
                &[rec(1, 0, 0, VenueInput::Stop), rec(2, 0, 1, f(123))]
            ),
            Err(ReplayError::AfterEnd { seq: 2 })
        );
        assert_eq!(
            replay(&cfg, &[rec(1, 0, 2, f(123))]),
            Err(ReplayError::WrongRow { seq: 1 })
        );
        let mut mislabelled = rec(1, 0, 2, VenueInput::Step(VenueStep::Index));
        mislabelled.key.sub = 8;
        assert_eq!(
            replay(&cfg, &[mislabelled]),
            Err(ReplayError::WrongRow { seq: 1 })
        );
        let mut fundamental = rec(1, 0, 1, f(123));
        fundamental.key.sub = 1;
        assert_eq!(
            replay(&cfg, &[fundamental]),
            Err(ReplayError::WrongRow { seq: 1 })
        );
        assert_eq!(
            replay(&cfg, &[rec(1, 5, 1, f(123)), rec(2, 4, 1, f(124))]),
            Err(ReplayError::OutOfOrder { seq: 2 })
        );
    }

    /// The inputs of a stressed R-M2 venue up to its 2.8 view at 2 s: ARB
    /// sells 50000 perps to NOISE at 100, the fundamental jumps to 120, and
    /// ARB (1M USDC) is due. `then` follows the 2.8 input.
    fn stressed(then: Option<VenueInput>) -> Vec<Recorded> {
        use xynthex_core::orders::{NewOrder, OrderCommand, OrderKind, Owner, Side, Tif};
        use xynthex_types::{AgentId, ClOrdId};
        let at = |s: u64| SimTime(s * SEC.0);
        let step = |st: VenueStep| VenueInput::Step(st);
        let order = |account: AccountId, cl: u64, side: Side, tif: Tif| {
            VenueInput::Order(CoreInput::Order(OrderCommand::New(NewOrder {
                flags: xynthex_core::orders::OrderFlags::NONE,
                owner: Owner::Agent(AgentId(account.get())),
                account,
                cl_ord_id: ClOrdId(cl),
                instrument: PERP,
                side,
                qty: Lots(50_000),
                kind: OrderKind::Limit {
                    price: Ticks(10_000),
                    tif,
                },
            })))
        };
        let cfg = Rm2Config::short(7);
        let mut inputs = vec![
            (at(0), step(VenueStep::Listing(listings(&cfg)))),
            (at(1), VenueInput::Fundamental(Decimal::from(100))),
            (at(1), step(VenueStep::Index)),
            (at(1), step(VenueStep::Fixings)),
            (at(1), step(VenueStep::Marks)),
            (at(1), order(ARB, 1, Side::Sell, Tif::Gtc)),
            (at(1), order(NOISE, 1, Side::Buy, Tif::Ioc)),
            (at(2), VenueInput::Fundamental(Decimal::from(120))),
            (at(2), step(VenueStep::Index)),
            (at(2), step(VenueStep::Marks)),
            (at(2), step(VenueStep::Collateral)),
        ];
        if let Some(input) = then {
            let t = if matches!(input, VenueInput::Step(VenueStep::Liquidation)) {
                at(2)
            } else {
                at(3)
            };
            inputs.push((t, input));
        }
        inputs
            .into_iter()
            .enumerate()
            .map(|(n, (t, input))| {
                let (class, sub) = row_of(&input);
                Recorded {
                    seq: n as u64 + 1,
                    key: OrderKey {
                        t,
                        class,
                        sub,
                        ins: n as u64 + 1,
                    },
                    input,
                }
            })
            .collect()
    }

    fn with_liquidation() -> Rm2Config {
        Rm2Config {
            liquidation: Some(xynthex_core::liquidation::LiquidationParams {
                max_slippage: Decimal::new(5, 2),
                option_max_slippage: None,
                max_levels: 10,
                target: xynthex_core::liquidation::Target::Maintenance,
                order: xynthex_core::liquidation::Order::LargestMm,
                bankrupt_wait: None,
            }),
            ..Rm2Config::short(7)
        }
    }

    /// The other half of the rule: a 2.8 input that emits `LiquidationDue`
    /// must be followed by the 2.9 input of the same instant. The stressed
    /// tape replays with it, and without it (the next input is a later
    /// fundamental) the replay raises the typed error at that input.
    #[test]
    fn replay_requires_the_liquidation_after_a_due_list() {
        let cfg = with_liquidation();
        let (lines, _, _) = replay_venue(
            &cfg,
            &stressed(Some(VenueInput::Step(VenueStep::Liquidation))),
        )
        .expect("a due list followed by 2.9 replays");
        assert!(lines.iter().any(|l| l.contains("Due(")), "{lines:?}");
        assert_eq!(
            replay(
                &cfg,
                &stressed(Some(VenueInput::Fundamental(Decimal::from(121))))
            ),
            Err(ReplayError::Liquidation { seq: 12 })
        );
    }

    /// `liq.order = cash-first` is refused by manifest validation until a
    /// margin-rs release offers the ordering (ADR 0014 section 4.1);
    /// `largest-mm` validates.
    #[test]
    fn a_cash_first_manifest_is_refused() {
        use xynthex_core::liquidation::{LiquidationParams, Order, Target};
        let with = |order| Rm2Config {
            liquidation: Some(LiquidationParams {
                max_slippage: Decimal::new(5, 2),
                option_max_slippage: None,
                max_levels: 10,
                target: Target::Maintenance,
                order,
                bankrupt_wait: None,
            }),
            ..Rm2Config::short(7)
        };
        assert_eq!(with(Order::LargestMm).validate(), Ok(()));
        assert_eq!(with(Order::CashFirst).validate(), Err("liq.order"));
    }

    /// A 2.9 input that no due list of the same instant precedes is a
    /// typed error (CORE 7.2, 10.3; ADR 0014 section 3), with liquidation
    /// on or off.
    #[test]
    fn replay_refuses_a_liquidation_without_a_due_list() {
        for liquidation in [
            None,
            Some(xynthex_core::liquidation::LiquidationParams {
                max_slippage: Decimal::new(5, 2),
                option_max_slippage: None,
                max_levels: 10,
                target: xynthex_core::liquidation::Target::Maintenance,
                order: xynthex_core::liquidation::Order::LargestMm,
                bankrupt_wait: None,
            }),
        ] {
            let cfg = Rm2Config {
                liquidation,
                ..Rm2Config::short(7)
            };
            let mut step = rec(1, 0, 2, VenueInput::Step(VenueStep::Liquidation));
            step.key.sub = 9;
            assert_eq!(
                replay(&cfg, &[step]),
                Err(ReplayError::Liquidation { seq: 1 })
            );
        }
    }
}
