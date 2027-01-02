//! The venue (XM2-18): one core state machine over every same-instant step
//! of CORE 2.2, so the dispatch loop applies one input at a time and the
//! tape records it.
//!
//! | Input | Step |
//! |---|---|
//! | [`VenueInput::Stop`] | class 0: the run stop |
//! | [`VenueInput::SpeedChange`] | class 0: the operator's speed change (CORE 4.3) |
//! | [`VenueInput::SessionOpen`] | class 0: an external session opens (XM4-07a) |
//! | [`VenueInput::AccountAdjust`] | class 0: an account adjustment (XM9-M4) |
//! | [`VenueInput::AccountOpen`] | class 0: dynamic external account creation (ADR 0019) |
//! | [`VenueInput::PositionMode`] | class 3: an account's position mode, set by a session (ADR 0028) |
//! | [`VenueInput::SessionClose`] | class 3: an external session closes |
//! | [`VenueInput::Fundamental`] | class 1: `S_t` (CORE 8.4) |
//! | [`VenueStep::Index`] to [`VenueStep::Liquidation`] | class 2, sub-steps 2.1 to 2.9 |
//! | [`VenueInput::Order`] | class 3: an order command, admitted (XM2-11) |
//!
//! [`Venue::apply`] is total: a failed step is a [`VenueOutput::Fatal`],
//! which ends the run (CORE 2.3, ECON 2.2 rule 5).

use crate::book_vol::VolEvent;
#[path = "venue_adl.rs"]
mod adl;
#[path = "venue_checkpoint.rs"]
mod checkpoint_impl;

use crate::calendar::Grid;
use crate::exchange::CoreInput;
use crate::funding::{FundingEngine, FundingRecord};
use crate::ledger::collateral::{AccountState, CollateralView, MarginParams, Prices};
use crate::ledger::fees::FeeSchedule;
use crate::lifecycle::{ExpiryRecord, expire, release};
use crate::liquidation::{
    BankruptClock, LiquidationParams, LiquidationRecord, MAINTENANCE_BUFFER, Outcome, PlanOrder,
    Target, slippage_cap, spot_sale_size,
};
use crate::listing::{Builder, Chain, GridListing, Listing, grid_specs};
use crate::margin_view::{MarginView, PositionLine, Reservation};
use crate::orders::{NewOrder, OrderCommand, OrderKind, Owner, PositionSide, Side, Tif};
use crate::outputs::{CancelReason, CancelReject, CoreOutput, RejectReason, ReplaceReject};
use crate::posting::{FillPrices, LedgeredExchange};
use crate::reference::{Fixing, IndexEvent, MarkEvent, MarkForward, ReferenceEngine};
use crate::risk::Gate;
use crate::roll::{RollRecord, roll};
use crate::sessions::{CloseReason, OpenReject, SessionClose, SessionOpen, Sessions};
use crate::triggers::{
    DEFAULT_CASCADE_CAP, TriggerCancelReason, TriggerChild, TriggerCommand, TriggerEvent,
    TriggerHost, TriggerReject, TriggerSource, Triggers, price_of,
};
use std::collections::{BTreeMap, BTreeSet};
use xynthex_types::{
    AccountId, ClOrdId, Decimal, InstrumentId, InstrumentKind, Lots, PublicationDecimals, Seq,
    SessionId, SimTime, Ticks, ValidatedSpec,
};

/// A class 2 sub-step (CORE 2.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VenueStep {
    /// 2.1: the index.
    Index,
    /// 2.2: the TWAP fixings due at `t`.
    Fixings,
    /// 2.3: the marks.
    Marks,
    /// 2.4: the perp premium samples.
    PremiumSample,
    /// 2.5: funding.
    Funding,
    /// 2.6: the expiry `T = t`.
    Expiry,
    /// 2.7: listings, each with its market order collar.
    Listing(Vec<(ValidatedSpec, Ticks)>),
    /// 2.7 at `t_0` under `lifecycle.listing = grid`: the full listing,
    /// built by the venue from its [`GridListing`] and the index at `t`
    /// (ECON 3.6, 3.9).
    GridListing,
    /// 2.7 at a later instant under `grid` (ECON 3.8, 3.9): the roll when
    /// the first option expiry settled at `t` in 2.6, then the strike
    /// refresh when `t` is a refresh instant. Either part may be empty.
    GridLifecycle,
    /// 2.8: the collateral views, then the accounts due for liquidation.
    Collateral,
    /// 2.9: the liquidation of the accounts due at `t` (ADR 0014; XM3-11a).
    Liquidation,
}

/// An account adjustment (XM9-M4; continuous market design 9.3): signed
/// USDC and XYZ quanta moved between `EXTERNAL` and `account`. An
/// operator's deposit, withdrawal or reset, or the driver's top up of an
/// agent account. It is an input like any other, so replay verifies it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccountAdjust {
    /// The account.
    pub account: AccountId,
    /// USDC quanta, signed (negative: a withdrawal).
    pub cash: i128,
    /// XYZ base quanta, signed.
    pub base: i128,
}

/// Dynamic external account creation (ADR 0019): registers a new participant
/// account in the ledger and external session table with `max_sessions >= 1`,
/// optionally funding it with non-negative `cash` (USDC quanta) and `base`
/// (XYZ quanta) from `EXTERNAL`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccountOpen {
    /// The new account id.
    pub account: AccountId,
    /// Maximum concurrent external sessions allowed (`>= 1`).
    pub max_sessions: u32,
    /// Initial USDC quanta (must be `>= 0`).
    pub cash: i128,
    /// Initial XYZ base quanta (must be `>= 0`).
    pub base: i128,
}

/// A change of an account's position mode (ADR 0028): hedge mode keeps a
/// long and a short leg per derivative, one way mode one net position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PositionModeChange {
    /// The external account.
    pub account: AccountId,
    /// True for hedge mode, false for one way.
    pub hedge: bool,
}

/// Why a [`PositionModeChange`] was refused; nothing changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PositionModeReject {
    /// Not one of the run's external accounts.
    UnknownAccount,
    /// The account has an open derivative position.
    OpenPosition,
    /// The account has a live order on a derivative.
    LiveOrder,
    /// The account has an open trigger on a derivative.
    OpenTrigger,
}

/// One venue input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VenueInput {
    /// Class 0: the run stop. It changes nothing and outputs nothing; the
    /// loop dispatches nothing after it.
    Stop,
    /// Class 0: the operator's speed change to factor `k` (CORE 4.3;
    /// `docs/design/gateway.md` 3.4). It changes no core state, touches no
    /// order and posts nothing to the ledger: its one output records the
    /// change's place among the inputs. The pacing component re-anchors
    /// after it; `k` was validated before admission.
    SpeedChange(Decimal),
    /// Class 0: an external session opens (XM4-07a; gateway.md 5.2). It
    /// changes no resting order and posts nothing to the ledger.
    SessionOpen(SessionOpen),
    /// Class 0: an account adjustment (XM9-M4). It touches no order; its
    /// postings and one [`VenueOutput::AccountAdjusted`] record it, or one
    /// [`VenueOutput::AccountAdjustRejected`] when the account is unknown
    /// or a withdrawal exceeds a balance.
    AccountAdjust(AccountAdjust),
    /// Class 0: dynamic external account creation (ADR 0019). Registers the
    /// account in the ledger and external session table and posts optional
    /// initial funding, emitting [`VenueOutput::AccountOpened`], or
    /// [`VenueOutput::AccountOpenRejected`] if the account already exists or
    /// parameters are invalid.
    AccountOpen(AccountOpen),
    /// Class 3: an account's position mode, set by a session of it (ADR
    /// 0028), in the order of the session's commands. It touches no order
    /// and posts nothing; one [`VenueOutput::PositionModeChanged`] or
    /// [`VenueOutput::PositionModeRejected`] records it.
    PositionMode(PositionModeChange),
    /// Class 3: an external session closes, cancelling its resting orders
    /// when it asked for cancel on disconnect (gateway.md 5.5).
    SessionClose(SessionClose),
    /// Class 1: the fundamental value at `t`.
    Fundamental(Decimal),
    /// Class 2.
    Step(VenueStep),
    /// Class 3.
    Order(CoreInput),
    /// Class 3: a trigger order placed or cancelled (XM8-15a).
    Trigger(TriggerCommand),
}

/// One venue output, in the order of its step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VenueOutput {
    /// The fundamental value recorded.
    Fundamental(Decimal),
    /// An index update.
    Index(IndexEvent),
    /// A fixing.
    Fixing(Fixing),
    /// A mark (spot, futures, perp, option, or a seed at listing).
    Mark(MarkEvent),
    /// A funding event; its flows are booked.
    Funding(FundingRecord),
    /// An expiry settled.
    Expiry(ExpiryRecord),
    /// A collateral view.
    Collateral(CollateralView),
    /// An order flow output, or a mass cancel of the expiry.
    Core(CoreOutput),
    /// An instrument listed by [`VenueStep::GridListing`], with its collar
    /// and fee schedule, before its seed mark: the taped record of the
    /// grid set (CORE 10.2, "Lifecycle parameters").
    Listed(ValidatedSpec, Ticks, FeeSchedule),
    /// A roll of the grid (ECON 3.8), before the instruments it lists.
    Roll(RollRecord),
    /// The forward of one option expiry at a mark event, under `grid`.
    Forward(ForwardEvent),
    /// The `book` volatility record of one expiry at a mark event.
    Vol(VolEvent),
    /// A record of liquidation: the due list of 2.8, or a pass of 2.9.
    Liquidation(LiquidationRecord),
    /// A step failed; the run stops.
    Fatal(String),
    /// A trigger output (XM8-15a).
    Trigger(TriggerEvent),
    /// The run's speed factor is now `k` (CORE 4.3): the one output of
    /// [`VenueInput::SpeedChange`]. It carries no wall time.
    SpeedChanged(Decimal),
    /// An account adjustment applied, after its postings (XM9-M4).
    AccountAdjusted(AccountAdjust),
    /// An account adjustment refused; nothing was posted.
    AccountAdjustRejected(AccountAdjust),
    /// A new external account was opened (and optionally funded) (ADR 0019).
    AccountOpened(AccountOpen),
    /// An account open was refused; nothing was created or posted.
    AccountOpenRejected(AccountOpen),
    /// An account has this position mode from now on (ADR 0028), also when
    /// it already had it.
    PositionModeChanged(PositionModeChange),
    /// A position mode change was refused; nothing changed.
    PositionModeRejected {
        /// The change.
        change: PositionModeChange,
        /// Why.
        reason: PositionModeReject,
    },
    /// The legs of a hedged account carried from the previous run (ADR
    /// 0028), after the [`VenueOutput::Carried`] net positions.
    CarriedLegs(crate::ledger::CarriedLegs),
    /// A position carried from the previous run (ADR 0026), set at the
    /// grid listing of `t_0` after the instruments it lists.
    Carried(crate::ledger::CarriedPosition),
    /// A carried position the run does not list, settled into the
    /// account's carried cash before the run (ADR 0026), told at the grid
    /// listing of `t_0` after the [`VenueOutput::Carried`] positions. No
    /// ledger input: the cash is already in the account's balance.
    CarrySettled(CarrySettled),
    /// A session opened with the next id.
    SessionOpened {
        /// Its id.
        session: SessionId,
        /// Its account.
        account: AccountId,
    },
    /// An open was refused; no id was assigned.
    SessionOpenRejected {
        /// The account named.
        account: AccountId,
        /// Why.
        reason: OpenReject,
    },
    /// A session closed, after the cancels of its resting orders, if any.
    SessionClosed {
        /// The session.
        session: SessionId,
        /// Why.
        reason: CloseReason,
        /// How many resting orders the close cancelled.
        cancelled: u32,
    },
    /// A close named a session that is not open.
    SessionCloseRejected {
        /// The session named.
        session: SessionId,
    },
}

impl VenueOutput {
    /// True if the run must stop.
    #[must_use]
    pub fn is_fatal(&self) -> bool {
        matches!(self, Self::Fatal(_)) || matches!(self, Self::Core(o) if o.is_fatal())
    }
}

/// The venue: the order flow with its ledger and admission, reference
/// prices and funding.
pub struct Venue {
    /// The last input applied, for the margin view's `seq`.
    applied: Seq,
    exchange: LedgeredExchange<Gate>,
    refs: ReferenceEngine,
    funding: FundingEngine,
    margin: MarginParams,
    decimals: PublicationDecimals,
    accounts: Vec<AccountId>,
    fundamental: Option<Decimal>,
    marks: BTreeMap<InstrumentId, Decimal>,
    grid: Option<GridListing>,
    state: Option<GridState>,
    /// `liq.*`; `None`: no liquidation (every run before schema 5).
    liquidation: Option<LiquidationParams>,
    /// Accounts in liquidation (ADR 0014 section 2).
    in_liquidation: BTreeSet<AccountId>,
    /// The accounts due at the last 2.8, consumed by 2.9.
    due: Vec<AccountId>,
    /// The last `ClOrdId` of [`Owner::Liquidation`].
    liquidation_orders: u64,
    /// Earmarks of the insurance fund, by account (ADR 0014 section 4).
    earmarks: BTreeMap<AccountId, i128>,
    /// How long each account with positions has had a shortfall, under
    /// `liq.bankrupt_wait` (ADR 0014 section 5.1).
    bankrupt: BTreeMap<AccountId, BankruptClock>,
    /// `adl.max_shift`.
    adl_max_shift: Decimal,
    /// External sessions (XM4-07a).
    sessions: Sessions,
    /// The trigger table (XM8-15a): canonical encoding, restorable.
    triggers: Triggers,
    /// The most triggers one input fires.
    trigger_cap: u32,
    /// The positions carried from the previous run (ADR 0026), set at the
    /// grid listing of `t_0`: configuration, like `trigger_cap`.
    carried: Vec<CarryIn>,
    /// The legs of the hedged accounts carried from the previous run (ADR
    /// 0028), likewise.
    carried_legs: Vec<CarryLegsIn>,
    /// The carried positions settled at the run change (ADR 0026), told
    /// at the grid listing of `t_0`: configuration, like `carried`.
    carry_settled: Vec<CarrySettled>,
}

/// A position carried from the previous run, by symbol (ADR 0026):
/// instrument ids are renumbered at each run, so the venue resolves the
/// symbol against its grid listing at `t_0`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CarryIn {
    /// The account, a declared external account.
    pub account: AccountId,
    /// The instrument's canonical symbol (ECON 3.1).
    pub symbol: String,
    /// Signed lots, not zero.
    pub q: i64,
    /// The basis in quanta (ECON 10.3).
    pub basis: i128,
}

/// The legs of a hedged account carried from the previous run, by symbol
/// (ADR 0028), beside the [`CarryIn`] of their net position, which a
/// matched pair does not have.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CarryLegsIn {
    /// The account, an external account in hedge mode.
    pub account: AccountId,
    /// The instrument's canonical symbol (ECON 3.1).
    pub symbol: String,
    /// Signed lots and basis of the long leg.
    pub long: (i64, i128),
    /// Signed lots and basis of the short leg.
    pub short: (i64, i128),
}

/// A carried position settled at the run change (ADR 0026): its instrument
/// is not listed in this run (its expiry passed between the runs), so the
/// host settled it into the account's carried cash at the index the
/// previous run ended at. Configuration, like [`CarryIn`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CarrySettled {
    /// The account, a declared external account.
    pub account: AccountId,
    /// The instrument's canonical symbol (ECON 3.1), from the previous run.
    pub symbol: String,
    /// The position settled, in signed lots, not zero.
    pub q: i64,
    /// The settlement price: the index the previous run ended at.
    pub price: Decimal,
    /// The cash it moved to the account, in quanta (negative when paid).
    pub cash: i128,
}

/// The forward of one option expiry at a mark event (ECON 6.3): its rule
/// (1, 2 or 3), `T_last` and the per-sample fallback count are in the
/// recorded [`MarkForward`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ForwardEvent {
    /// The mark event.
    pub t: SimTime,
    /// The option expiry.
    pub expiry: SimTime,
    /// Its forward and rule.
    pub forward: MarkForward,
}

/// The lifecycle state under `grid`: the listed grid with its owners, the
/// strike lattice of every live chain, and the series added by refresh.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GridState {
    /// The listed expiries and their owners.
    pub grid: Grid,
    /// Live chains by expiry.
    pub chains: BTreeMap<SimTime, Chain>,
    /// Option series (calls and puts) listed by strike refresh so far.
    pub refresh_series: u64,
    /// The run start.
    pub t0: SimTime,
}

struct Published<'a> {
    index: Decimal,
    marks: &'a BTreeMap<InstrumentId, Decimal>,
}

impl Prices for Published<'_> {
    fn index(&self) -> Decimal {
        self.index
    }
    fn mark(&self, instrument: InstrumentId) -> Option<Decimal> {
        self.marks.get(&instrument).copied()
    }
}

impl Venue {
    /// A venue over its parts; `accounts` get a collateral view at 2.8, in
    /// this order.
    #[must_use]
    pub fn new(
        exchange: LedgeredExchange<Gate>,
        refs: ReferenceEngine,
        funding: FundingEngine,
        margin: MarginParams,
        decimals: PublicationDecimals,
        accounts: Vec<AccountId>,
    ) -> Self {
        let mut exchange = exchange;
        // The venue reports every mark write to the gate (`record_marks`,
        // expiry), so admission can read the M2 aggregates (ADR 0018).
        exchange
            .exchange_mut()
            .admission_mut()
            .set_admission_aggregates(true);
        Self {
            exchange,
            refs,
            funding,
            margin,
            decimals,
            accounts,
            applied: Seq(0),
            fundamental: None,
            marks: BTreeMap::new(),
            grid: None,
            state: None,
            liquidation: None,
            in_liquidation: BTreeSet::new(),
            due: Vec::new(),
            liquidation_orders: 0,
            earmarks: BTreeMap::new(),
            bankrupt: BTreeMap::new(),
            adl_max_shift: Decimal::new(10, 2),
            sessions: Sessions::default(),
            triggers: Triggers::default(),
            trigger_cap: DEFAULT_CASCADE_CAP,
            carried: Vec::new(),
            carried_legs: Vec::new(),
            carry_settled: Vec::new(),
        }
    }

    /// `account`'s M2 admission sums `(RES, DV, IM)` from its record,
    /// synced at the venue's published prices, and from a record built
    /// from scratch ([`LedgeredExchange::admission_sums`]), for tests.
    #[doc(hidden)]
    pub fn admission_sums(&mut self, account: AccountId) -> Option<[(i128, i128, i128); 2]> {
        let index = self.refs.index();
        let marks = &self.marks;
        let prices = move |id| FillPrices {
            index,
            mark: marks.get(&id).copied(),
        };
        let prices = &prices;
        self.exchange.admission_sums(account, prices)
    }

    /// Liquidates under `params` (sub-step 2.9).
    #[must_use]
    pub const fn with_liquidation(mut self, params: LiquidationParams) -> Self {
        self.liquidation = Some(params);
        self
    }

    /// Sets an instrument's status outside the taped inputs, for tests of
    /// a halted instrument: no venue input halts one yet.
    #[doc(hidden)]
    pub fn set_status(
        &mut self,
        id: InstrumentId,
        status: crate::router::InstrumentStatus,
    ) -> bool {
        self.exchange
            .exchange_mut()
            .router_mut()
            .set_status(id, status)
    }

    /// `adl.max_shift` (default 0.10). The fund's endowment is a ledger
    /// input at `t_0` ([`crate::ledger::LedgerInput::InsuranceEndowment`]).
    #[must_use]
    pub const fn with_adl_max_shift(mut self, max_shift: Decimal) -> Self {
        self.adl_max_shift = max_shift;
        self
    }

    /// The earmarks of the insurance fund.
    #[must_use]
    pub const fn earmarks(&self) -> &BTreeMap<AccountId, i128> {
        &self.earmarks
    }

    /// The accounts in liquidation.
    #[must_use]
    pub const fn in_liquidation(&self) -> &BTreeSet<AccountId> {
        &self.in_liquidation
    }

    /// The lifecycle state under `grid`, after the listing at `t_0`.
    #[must_use]
    pub const fn grid_state(&self) -> Option<&GridState> {
        self.state.as_ref()
    }

    /// Turns the gate's fast exact scenario figures on (the default) or
    /// off (XM4-00): off, every figure comes from margin-rs. A host
    /// option: no output depends on it.
    pub fn set_fast_scenario_figures(&mut self, on: bool) {
        self.exchange
            .exchange_mut()
            .admission_mut()
            .set_fast_figures(on);
    }

    /// The margin view of `account` after the last input applied (XM3-10,
    /// N-MG1): the collateral view at the published marks, the open
    /// positions and the resting orders, all at that one `seq`. It reads
    /// only; margin-rs never writes a balance (ADR 0009).
    ///
    /// # Errors
    ///
    /// The ledger's errors, as text.
    pub fn margin_view(&self, account: AccountId) -> Result<MarginView, String> {
        let prices = Published {
            index: self.refs.index(),
            marks: &self.marks,
        };
        // An evaluation site: the view is read through the records.
        let previous = self.exchange.exchange().admission().state(account);
        let view = self
            .exchange
            .pm_view(account, &prices, &self.margin, previous)
            .map_err(|e| e.to_string())?;
        let ledger = self.exchange.ledger();
        let mut positions = Vec::new();
        for ((a, id), p) in ledger.positions() {
            if *a != account || p.q == 0 {
                continue;
            }
            let spec = ledger
                .instrument_spec(*id)
                .ok_or_else(|| "a position on an unknown instrument".to_owned())?
                .spec();
            positions.push(PositionLine {
                instrument: *id,
                kind: spec.kind,
                contracts: Decimal::from(p.q)
                    .checked_mul(spec.lot)
                    .ok_or_else(|| "position contracts overflow".to_owned())?,
                multiplier: spec.contract_size,
                mark: self.marks.get(id).copied(),
                basis: p.basis,
            });
        }
        let reservations = self
            .exchange
            .exchange()
            .table()
            .iter()
            .filter(|e| e.account == account)
            .map(|e| Reservation {
                order: e.id,
                instrument: e.instrument,
                side: e.side,
                leaves: e.leaves,
                limit: e.limit,
            })
            .collect();
        Ok(MarginView {
            seq: self.applied,
            view,
            positions,
            reservations,
        })
    }

    /// Declares the external accounts and their session limits
    /// (gateway.md 7.1); without them every [`SessionOpen`] is refused.
    ///
    /// # Errors
    ///
    /// The name of the first refused field: the reserved account
    /// [`RESERVED_ACCOUNT`](crate::sessions::RESERVED_ACCOUNT)
    /// (`external.reserved`) whatever the venue's accounts, an account that
    /// is not one of the venue's accounts (`external.account`), a repeated account
    /// (`external.repeated`), or a limit of 0 (`external.max_sessions`).
    pub fn with_external_accounts(
        mut self,
        external: impl IntoIterator<Item = (AccountId, u32)>,
    ) -> Result<Self, &'static str> {
        let list: Vec<(AccountId, u32)> = external.into_iter().collect();
        let mut seen = BTreeSet::new();
        for (account, limit) in &list {
            if *account == crate::sessions::RESERVED_ACCOUNT {
                return Err("external.reserved");
            }
            if !self.accounts.contains(account) {
                return Err("external.account");
            }
            if !seen.insert(*account) {
                return Err("external.repeated");
            }
            if *limit == 0 {
                return Err("external.max_sessions");
            }
        }
        self.sessions = Sessions::new(list);
        Ok(self)
    }

    /// The session table.
    #[must_use]
    pub const fn sessions(&self) -> &Sessions {
        &self.sessions
    }

    /// Lists from `grid` at the [`VenueStep::GridListing`] input
    /// (`lifecycle.listing = grid`).
    #[must_use]
    pub fn with_grid(mut self, grid: GridListing) -> Self {
        self.grid = Some(grid);
        self
    }

    /// The order flow, ledger and admission.
    #[must_use]
    pub const fn exchange(&self) -> &LedgeredExchange<Gate> {
        &self.exchange
    }

    /// Takes the ledger's journal entries (`Ledger::take_journal`): a host
    /// that has streamed them drains the venue at a segment boundary.
    pub fn take_journal(&mut self) -> Vec<crate::ledger::JournalEntry> {
        self.exchange.ledger_mut().take_journal()
    }

    /// The last fundamental value the venue recorded, `None` before the
    /// first.
    #[must_use]
    pub const fn fundamental(&self) -> Option<Decimal> {
        self.fundamental
    }

    /// Reference prices.
    #[must_use]
    pub const fn references(&self) -> &ReferenceEngine {
        &self.refs
    }

    /// The last published mark of each instrument.
    #[must_use]
    pub const fn marks(&self) -> &BTreeMap<InstrumentId, Decimal> {
        &self.marks
    }

    /// Applies one input. The router's book clock must already be at `t`
    /// (the driver sets it). A failure keeps every output already committed
    /// by the step, then ends with [`VenueOutput::Fatal`].
    pub fn apply(&mut self, seq: Seq, t: SimTime, input: &VenueInput) -> Vec<VenueOutput> {
        self.applied = seq;
        let mut out = Vec::new();
        let watched = self.reduce_only_trigger_positions(input);
        let result = self
            .step(seq, t, input, &mut out)
            .and_then(|()| self.trim_legs(seq, None, &mut out).map(|_| ()))
            .and_then(|()| self.evaluate_triggers(seq, t, input, &mut out))
            .and_then(|()| self.trim_reduce_only(seq, input, &mut out));
        if result.is_ok() {
            self.disarm_reduce_only_triggers(&watched, &mut out);
        }
        if let Err(reason) = result {
            out.push(VenueOutput::Fatal(reason));
        }
        out
    }

    /// Issue #21: after each input, cancels every resting reduce-only order
    /// its account's position no longer covers (`CancelReason::ReduceOnly`).
    /// Per account, instrument and side, the orders are taken in
    /// `OrderId` order and kept while their open quantities fit in the
    /// position's size on its reducing side; the rest are cancelled whole.
    /// Nothing is read and nothing is emitted when no reduce-only order
    /// rests, so a run without one keeps its outputs.
    fn trim_reduce_only(
        &mut self,
        seq: Seq,
        input: &VenueInput,
        out: &mut Vec<VenueOutput>,
    ) -> Result<(), String> {
        let table = self.exchange.exchange().table();
        if table.reduce_only().is_empty() || matches!(input, VenueInput::Stop) {
            return Ok(());
        }
        self.trim_closes(seq, None, out).map(|_| ())
    }

    /// [`Self::trim_reduce_only`] inside an input, for the closes of a leg
    /// only (ADR 0028): after the step, after each trigger child and after
    /// each liquidation, so a later fill of the same input never takes a
    /// close its leg no longer covers. Those of a one way account wait for
    /// the end of the input, as before. Returns the cancels emitted.
    fn trim_legs(
        &mut self,
        seq: Seq,
        first: Option<xynthex_types::OrderId>,
        out: &mut Vec<VenueOutput>,
    ) -> Result<usize, String> {
        if self.exchange.ledger().hedged().is_empty()
            || self.exchange.exchange().table().reduce_only().is_empty()
        {
            return Ok(0);
        }
        self.trim_closes(seq, Some(first), out)
    }

    /// The pass of [`Self::trim_reduce_only`]; `legs` limits it to the
    /// closes of a leg and names the one to keep before the older ones.
    fn trim_closes(
        &mut self,
        seq: Seq,
        legs: Option<Option<xynthex_types::OrderId>>,
        out: &mut Vec<VenueOutput>,
    ) -> Result<usize, String> {
        let table = self.exchange.exchange().table();
        let first = legs.flatten();
        let order = first
            .iter()
            .chain(table.reduce_only().iter().filter(|id| Some(**id) != first));
        let mut covered: BTreeMap<(AccountId, InstrumentId, bool), u64> = BTreeMap::new();
        let mut ids = Vec::new();
        for id in order {
            let entry = table
                .get(*id)
                .ok_or_else(|| format!("reduce-only index names a dead order {id}"))?;
            if legs.is_some() && entry.flags.leg.is_none() {
                continue;
            }
            let q =
                self.exchange
                    .ledger()
                    .closable_q(entry.account, entry.instrument, entry.flags.leg);
            let used = covered
                .entry((entry.account, entry.instrument, entry.side == Side::Buy))
                .or_insert(0);
            if crate::exchange::reduce_only_fits(q, entry.side, entry.leaves.0, *used) {
                *used += entry.leaves.0;
            } else {
                ids.push(entry.id);
            }
        }
        if ids.is_empty() {
            return Ok(0);
        }
        let cancels =
            self.exchange
                .exchange_mut()
                .cancel_orders(seq, &ids, CancelReason::ReduceOnly);
        if let Some(o) = cancels.iter().find(|o| o.is_fatal()) {
            return Err(format!("a reduce-only cancel failed: {o:?}"));
        }
        let n = cancels.len();
        out.extend(cancels.into_iter().map(VenueOutput::Core));
        Ok(n)
    }

    /// The positions the open triggers that may only reduce watch, read
    /// before an input: per account, instrument and leg (ADR 0028), the
    /// signed size. Empty when no
    /// reduce-only trigger is open or the input is the run stop, so a run
    /// without one reads nothing.
    fn reduce_only_trigger_positions(&self, input: &VenueInput) -> BTreeMap<WatchedPosition, i64> {
        if self.triggers.is_empty() || matches!(input, VenueInput::Stop) {
            return BTreeMap::new();
        }
        let ledger = self.exchange.ledger();
        self.triggers
            .open()
            .filter(|(_, p)| p.only_reduces())
            .map(|(_, p)| {
                let key = (p.account, p.instrument, p.leg);
                (key, ledger.closable_q(key.0, key.1, key.2))
            })
            .collect()
    }

    /// After each input (after the reduce-only orders), cancels every open
    /// reduce-only trigger whose position the input changed and left flat
    /// or on the trigger's side (`TriggerCancelReason::ReduceOnly`, in
    /// trigger id order): it could no longer reduce, and left armed it
    /// would close a position opened later. A position that only shrank
    /// keeps its triggers (their children are clipped when they fire,
    /// CORE 8.3.5); a trigger placed while flat stays until the position
    /// it was placed for moves. `before` is
    /// [`Self::reduce_only_trigger_positions`] of the input.
    fn disarm_reduce_only_triggers(
        &mut self,
        before: &BTreeMap<WatchedPosition, i64>,
        out: &mut Vec<VenueOutput>,
    ) {
        if before.is_empty() {
            return;
        }
        let ledger = self.exchange.ledger();
        let moved: BTreeMap<WatchedPosition, i64> = before
            .iter()
            .filter_map(|(key, q)| {
                let now = ledger.closable_q(key.0, key.1, key.2);
                (now != *q).then_some((*key, now))
            })
            .collect();
        if moved.is_empty() {
            return;
        }
        let cancels = self.triggers.cancel_where(
            |p| {
                p.only_reduces()
                    && moved
                        .get(&(p.account, p.instrument, p.leg))
                        .is_some_and(|q| crate::triggers::closable(*q, p.side, p.qty).is_none())
            },
            TriggerCancelReason::ReduceOnly,
        );
        out.extend(cancels.into_iter().map(VenueOutput::Trigger));
    }

    /// A mass cancel (issue #22): the sender's own live orders it reaches,
    /// in `OrderId` order (`CancelReason::MassCancel`, then the L2 deltas),
    /// then, with `triggers`, its own open triggers on the same filters,
    /// in trigger id order (`TriggerCancelReason::Requested`), then one
    /// `MassCancelled` with the counts.
    fn mass_cancel(
        &mut self,
        seq: Seq,
        m: &crate::orders::MassCancel,
        out: &mut Vec<VenueOutput>,
    ) -> Result<(), String> {
        if !self.exchange.exchange().mass_cancel_listed(m) {
            out.push(VenueOutput::Core(CoreOutput::MassCancelRejected {
                command: *m,
                reason: CancelReject::UnknownInstrument,
            }));
            return Ok(());
        }
        let ids = self.exchange.exchange().mass_cancel_ids(m);
        if !ids.is_empty() {
            let cancels =
                self.exchange
                    .exchange_mut()
                    .cancel_orders(seq, &ids, CancelReason::MassCancel);
            if let Some(o) = cancels.iter().find(|o| o.is_fatal()) {
                return Err(format!("a mass cancel failed: {o:?}"));
            }
            out.extend(cancels.into_iter().map(VenueOutput::Core));
        }
        let triggers = if m.triggers {
            self.triggers.cancel_where(
                |p| m.matches(p.owner, p.account, p.instrument, p.side),
                TriggerCancelReason::Requested,
            )
        } else {
            Vec::new()
        };
        let report = crate::outputs::MassCancelReport {
            command: *m,
            orders: count(0, ids.len())?,
            triggers: count(0, triggers.len())?,
        };
        out.extend(triggers.into_iter().map(VenueOutput::Trigger));
        out.push(VenueOutput::Core(CoreOutput::MassCancelled(report)));
        Ok(())
    }

    /// The trigger table (XM8-15a).
    #[must_use]
    pub const fn triggers(&self) -> &Triggers {
        &self.triggers
    }

    /// The positions carried from the previous run (ADR 0026), set by the
    /// grid listing of `t_0` after its instruments are listed, in this
    /// order, each as one [`crate::ledger::LedgerInput::Carry`] and one
    /// [`VenueOutput::Carried`]. The listing lists the strike of each
    /// carried option of a listed expiry in its chain, call and put, even
    /// when the chain, centred anew, leaves it out; a strike refresh then
    /// does not list it again. A symbol the listing does not list (its
    /// expiry is past) is skipped: the host settles such a position before
    /// the run (`xynthex_scenarios::account_carry`) and tells it through
    /// [`Self::with_carry_settled`], so none reaches the venue as a position.
    #[must_use]
    pub fn with_carried(mut self, carried: Vec<CarryIn>) -> Self {
        self.carried = carried;
        self
    }

    /// Starts with `hedged` in hedge mode and their carried `legs` (ADR
    /// 0028), set at the grid listing of `t_0` after the carried net
    /// positions, each as one [`crate::ledger::LedgerInput::CarryLegs`] and
    /// one [`VenueOutput::CarriedLegs`]. A symbol not listed is skipped, as
    /// in [`Self::with_carried`].
    ///
    /// # Errors
    ///
    /// `hedged` for an account that is not one of the external accounts,
    /// which are declared first.
    pub fn with_hedged(
        mut self,
        hedged: impl IntoIterator<Item = AccountId>,
        legs: Vec<CarryLegsIn>,
    ) -> Result<Self, &'static str> {
        for account in hedged {
            if !self.sessions.external_accounts().contains_key(&account)
                || self
                    .exchange
                    .ledger_mut()
                    .set_hedged(account, true)
                    .is_err()
            {
                return Err("hedged");
            }
        }
        self.carried_legs = legs;
        Ok(self)
    }

    /// The carried positions the host settled at the run change (ADR
    /// 0026), each told as one [`VenueOutput::CarrySettled`] at the grid
    /// listing of `t_0`, after the [`VenueOutput::Carried`] positions, in
    /// this order. They move no cash: their cash is in the carried
    /// balances.
    #[must_use]
    pub fn with_carry_settled(mut self, settled: Vec<CarrySettled>) -> Self {
        self.carry_settled = settled;
        self
    }

    /// Sets the cascade cap: the most triggers one input fires (at least
    /// 1).
    pub fn set_trigger_cascade_cap(&mut self, cap: u32) {
        self.trigger_cap = cap.max(1);
    }

    /// The cascade cap.
    #[must_use]
    pub const fn trigger_cascade_cap(&self) -> u32 {
        self.trigger_cap
    }

    /// The trigger evaluation of one input, its fixed point after its own
    /// outputs (XM8-15a): the input's trades are `Last` values, a marks
    /// step's marks are `Mark` values and an index step's index is the
    /// `Index` value. A stop evaluates nothing.
    fn evaluate_triggers(
        &mut self,
        seq: Seq,
        t: SimTime,
        input: &VenueInput,
        out: &mut Vec<VenueOutput>,
    ) -> Result<(), String> {
        if self.triggers.is_empty() || matches!(input, VenueInput::Stop) {
            return Ok(());
        }
        // The values this input produced, from its own outputs only: its
        // trades, its marks and its index.
        let mut trades = Vec::new();
        let mut marks = BTreeMap::new();
        let mut index = None;
        let mut core = 0_u32;
        for o in out.iter() {
            match o {
                VenueOutput::Core(c) => {
                    core = count(core, 1)?;
                    if let CoreOutput::Trade(trade) = c {
                        trades.push((trade.instrument, trade.price));
                    }
                }
                VenueOutput::Mark(m) => {
                    marks.insert(m.instrument, m.value);
                }
                VenueOutput::Index(e) => index = Some(e.value),
                _ => {}
            }
        }
        let mut table = std::mem::take(&mut self.triggers);
        let cap = self.trigger_cap;
        let mut host = Host {
            marks,
            index,
            venue: self,
            seq,
            t,
            core,
            out,
        };
        let result = table.evaluate(&mut host, &trades, cap);
        self.triggers = table;
        result
    }

    /// The venue's own checks of a trigger command (XM8-15a), before the
    /// table's: the session, the account, the instrument, that the level
    /// and a limit price fit as prices, and that the owner has not used
    /// the client id.
    fn trigger_refusal(&self, command: &TriggerCommand) -> Option<TriggerReject> {
        let account = command.account();
        if let Owner::Session(session) = command.owner() {
            match self.sessions.open_account(session) {
                Some(a) if a == account => {}
                _ => return Some(TriggerReject::Session),
            }
        }
        if !self.accounts.contains(&account) {
            return Some(TriggerReject::UnknownAccount);
        }
        if let TriggerCommand::Place(p) = command {
            let Some(spec) = self.exchange.ledger().instrument_spec(p.instrument) else {
                return Some(TriggerReject::UnknownInstrument);
            };
            let tick = spec.spec().tick;
            let (min, max) = (spec.spec().min_qty, spec.spec().max_qty);
            let limit = match p.child {
                TriggerChild::Market => None,
                TriggerChild::Limit { price, .. } => Some(price),
            };
            if self
                .exchange
                .exchange()
                .router()
                .slot(p.instrument)
                .is_some_and(|s| s.status == crate::router::InstrumentStatus::Expired)
            {
                return Some(TriggerReject::Invalid);
            }
            if std::iter::once(p.level)
                .chain(limit)
                .any(|t| price_of(t, tick).is_none())
            {
                return Some(TriggerReject::Invalid);
            }
            if self
                .exchange
                .exchange()
                .table()
                .cl_ord_id_used(p.owner, p.cl_ord_id)
            {
                return Some(TriggerReject::DuplicateClOrdId);
            }
            if self.exchange.leg_required(account, p.instrument) != p.leg.is_some() {
                return Some(TriggerReject::PositionSide);
            }
            // Reduce only on the side that opens the leg can never fire.
            if p.reduce_only && p.leg.is_some_and(|leg| !leg.closed_by(p.side == Side::Buy)) {
                return Some(TriggerReject::Invalid);
            }
            // The static size limits, at placement and after the checks an
            // order takes first (CORE 8.3.5). No dust close: a trigger
            // rests, and a child below `min_qty` could only be refused.
            if p.qty.0 != 0 && (p.qty < min || p.qty > max) {
                return Some(TriggerReject::QuantityOutOfRange);
            }
        }
        // Client ids are per owner: an owner that used the id itself, for
        // a trigger now gone or an order, is answered `UnknownTrigger`, not
        // `NotOwner` for another owner's trigger with the same id.
        if let TriggerCommand::Cancel(c) = command
            && !self.triggers.owns(c.owner, c.cl_ord_id)
            && self
                .exchange
                .exchange()
                .table()
                .cl_ord_id_used(c.owner, c.cl_ord_id)
        {
            return Some(TriggerReject::UnknownTrigger);
        }
        None
    }

    /// Lists each spec with its seed mark, in order (sub-step 2.7).
    fn list(
        &mut self,
        listings: &[(ValidatedSpec, Ticks)],
        t: SimTime,
        out: &mut Vec<VenueOutput>,
    ) -> Result<(), String> {
        for (spec, collar) in listings {
            self.exchange
                .list(spec.clone(), *collar, orderbook_rs::STPMode::CancelTaker)
                .map_err(|e| e.to_string())?;
            self.seed(spec, t, out)?;
        }
        Ok(())
    }

    /// Lists grid instruments new to the ledger, each as a `Listed` output
    /// followed by its seed mark.
    /// Sets the carried positions (ADR 0026) on the instruments the grid
    /// listing just listed (`out[from..]`).
    fn carry(
        &mut self,
        seq: Seq,
        t: SimTime,
        from: usize,
        out: &mut Vec<VenueOutput>,
    ) -> Result<(), String> {
        if self.carried.is_empty() && self.carried_legs.is_empty() && self.carry_settled.is_empty()
        {
            return Ok(());
        }
        let ids: BTreeMap<String, InstrumentId> = out[from..]
            .iter()
            .filter_map(|o| match o {
                VenueOutput::Listed(spec, ..) => Some((spec.spec().symbol.clone(), spec.spec().id)),
                _ => None,
            })
            .collect();
        for c in std::mem::take(&mut self.carried) {
            let Some(instrument) = ids.get(&c.symbol).copied() else {
                continue;
            };
            let position = crate::ledger::CarriedPosition {
                account: c.account,
                instrument,
                q: c.q,
                basis: c.basis,
            };
            self.exchange
                .ledger_mut()
                .apply(&crate::ledger::LedgerInput::Carry { seq, t, position })
                .map_err(|e| e.to_string())?;
            out.push(VenueOutput::Carried(position));
        }
        let mut legs: BTreeMap<(AccountId, InstrumentId), crate::ledger::CarriedLegs> =
            BTreeMap::new();
        let spot = |ledger: &crate::ledger::Ledger, id| {
            ledger
                .instrument_spec(id)
                .is_none_or(|s| s.spec().kind == InstrumentKind::Spot)
        };
        for c in std::mem::take(&mut self.carried_legs) {
            let Some(instrument) = ids.get(&c.symbol).copied() else {
                continue;
            };
            // Spot has no legs.
            if spot(self.exchange.ledger(), instrument) {
                continue;
            }
            legs.insert(
                (c.account, instrument),
                crate::ledger::CarriedLegs {
                    account: c.account,
                    instrument,
                    long: c.long,
                    short: c.short,
                },
            );
        }
        // A hedged account's net position with no legs recorded is one leg.
        let ledger = self.exchange.ledger();
        for (key, p) in ledger.positions() {
            if p.q == 0 || !ledger.is_hedged(key.0) || spot(ledger, key.1) {
                continue;
            }
            let whole = (p.q, p.basis);
            legs.entry(*key)
                .or_insert_with(|| crate::ledger::CarriedLegs {
                    account: key.0,
                    instrument: key.1,
                    long: if p.q > 0 { whole } else { (0, 0) },
                    short: if p.q < 0 { whole } else { (0, 0) },
                });
        }
        for legs in legs.into_values() {
            self.exchange
                .ledger_mut()
                .apply(&crate::ledger::LedgerInput::CarryLegs { seq, t, legs })
                .map_err(|e| e.to_string())?;
            out.push(VenueOutput::CarriedLegs(legs));
        }
        out.extend(
            std::mem::take(&mut self.carry_settled)
                .into_iter()
                .map(VenueOutput::CarrySettled),
        );
        Ok(())
    }

    fn list_grid(
        &mut self,
        listings: Vec<Listing>,
        t: SimTime,
        out: &mut Vec<VenueOutput>,
    ) -> Result<(), String> {
        for (spec, collar, fees) in listings {
            self.exchange
                .list_new(
                    spec.clone(),
                    fees,
                    collar,
                    orderbook_rs::STPMode::CancelTaker,
                )
                .map_err(|e| e.to_string())?;
            out.push(VenueOutput::Listed(spec.clone(), collar, fees));
            self.seed(&spec, t, out)?;
        }
        Ok(())
    }

    /// Sub-step 2.7 under `grid` after `t_0` (ECON 3.8, 3.9): the roll, if
    /// the first option expiry settled at `t`, then the strike refresh, if
    /// `t` is a refresh instant. Ids follow ECON 3.8: the new future, the
    /// new chain, then the refreshed strikes by expiry and strike.
    fn grid_lifecycle(&mut self, t: SimTime, out: &mut Vec<VenueOutput>) -> Result<(), String> {
        let text = |e: &dyn std::fmt::Display| e.to_string();
        let params = self
            .grid
            .clone()
            .ok_or_else(|| "a grid lifecycle input with no grid parameters".to_owned())?;
        let mut state = self
            .state
            .clone()
            .ok_or_else(|| "a grid lifecycle input before the grid listing".to_owned())?;
        let cal = params.calendar;
        let first = self.exchange.exchange().router().len();
        let mut b = Builder::new(&params, t, first);
        let first_day = *state
            .grid
            .option_days()
            .first()
            .ok_or_else(|| "an empty grid".to_owned())?;
        if cal.expiry(first_day).map_err(|e| text(&e))? == t {
            // The roll needs the settlement of 2.6 at `t` (ECON 3.8): every
            // instrument of the expiry must be `Expired` by now.
            let router = self.exchange.exchange().router();
            let pending = (0..router.len()).any(|i| {
                u32::try_from(i)
                    .ok()
                    .and_then(|i| router.slot(InstrumentId(i)))
                    .is_some_and(|s| {
                        s.status != crate::router::InstrumentStatus::Expired
                            && s.spec.spec().dated.is_some_and(|d| d.expiry == t)
                    })
            });
            if pending {
                return Err("a roll at an expiry that 2.6 has not settled".to_owned());
            }
            let (record, after) =
                roll(&cal, &state.grid, params.second_weekly).map_err(|e| text(&e))?;
            state.chains.remove(&t);
            if let Some(f) = &record.future {
                b.future(f.day).map_err(|e| text(&e))?;
            }
            let n = record.option.day;
            let expiry = cal.expiry(n).map_err(|e| text(&e))?;
            let c = self
                .refs
                .listing_centre(t, expiry, params.window_at(expiry, t))
                .map_err(|e| text(&e))?;
            let chain = b.chain(n, c).map_err(|e| text(&e))?;
            state.chains.insert(expiry, chain);
            state.grid = after;
            out.push(VenueOutput::Roll(record));
        }
        if is_refresh_instant(&params, state.t0, t) {
            let lead = cal.min_listing_lead.0;
            for chain in state.chains.values_mut() {
                if chain.listed >= t || chain.expiry.0 <= t.0.saturating_add(lead) {
                    continue;
                }
                let c = self
                    .refs
                    .listing_centre(t, chain.expiry, params.window_at(chain.expiry, t))
                    .map_err(|e| text(&e))?;
                let mut added = chain
                    .refresh(c, params.strikes.count)
                    .map_err(|e| text(&e))?;
                // A strike kept for a carried position (ADR 0026) is listed
                // already, outside the lattice's bounds.
                let kept = self.listed_strikes(chain.expiry);
                let before = added.len();
                added.retain(|k| !kept.contains(k));
                chain.refresh_series -= 2 * (before - added.len()) as u64;
                if added.is_empty() {
                    continue;
                }
                b.strikes(chain.day, &added).map_err(|e| text(&e))?;
                state.refresh_series += 2 * added.len() as u64;
            }
        }
        self.list_grid(b.finish(), t, out)?;
        self.state = Some(state);
        Ok(())
    }

    /// The strikes listed for options of `expiry`.
    fn listed_strikes(&self, expiry: SimTime) -> BTreeSet<u64> {
        let router = self.exchange.exchange().router();
        (0..router.len())
            .filter_map(|i| u32::try_from(i).ok())
            .filter_map(|i| router.slot(InstrumentId(i)))
            .filter_map(|s| {
                let spec = s.spec.spec();
                match spec.kind {
                    InstrumentKind::Option { strike, .. }
                        if spec.dated.is_some_and(|d| d.expiry == expiry) =>
                    {
                        Some(strike)
                    }
                    _ => None,
                }
            })
            .collect()
    }

    /// The seed mark of a listed instrument (ECON 5.1).
    fn seed(
        &mut self,
        spec: &ValidatedSpec,
        t: SimTime,
        out: &mut Vec<VenueOutput>,
    ) -> Result<(), String> {
        if let Some(seed) = self.refs.list(spec, t).map_err(|e| e.to_string())? {
            self.record_marks(std::slice::from_ref(&seed))?;
            out.push(VenueOutput::Mark(seed));
        }
        Ok(())
    }

    /// Records published marks; under the scenario rule, each option mark
    /// also sets that option's scenario values (ADR 0014 section 6), which
    /// are never published.
    fn record_marks(&mut self, marks: &[MarkEvent]) -> Result<(), String> {
        let points = self
            .exchange
            .exchange()
            .admission()
            .rule()
            .pm()
            .map(crate::scenario_margin::PmParams::points);
        // One `tau_eff` per window and instant for the whole batch.
        let mut taus = crate::reference::TauCache::new();
        for m in marks {
            self.marks.insert(m.instrument, m.value);
            self.exchange
                .exchange_mut()
                .admission_mut()
                .mark_changed(m.instrument);
            if let Some(points) = &points
                && m.forward.is_some()
            {
                let values = self
                    .refs
                    .scenario_values_with(m, points, &mut taus)
                    .map_err(|e| e.to_string())?;
                self.exchange
                    .exchange_mut()
                    .admission_mut()
                    .set_scenarios(m.instrument, points.iter().copied().zip(values).collect());
            }
        }
        Ok(())
    }

    /// Applies an account adjustment (XM9-M4): its postings, then
    /// [`VenueOutput::AccountAdjusted`]; or, for an account outside the run
    /// or a withdrawal past a balance, [`VenueOutput::AccountAdjustRejected`]
    /// and nothing posted. A refusal is not fatal.
    fn adjust(&mut self, seq: Seq, t: SimTime, adjust: AccountAdjust, out: &mut Vec<VenueOutput>) {
        let applied = if self.accounts.contains(&adjust.account) {
            self.exchange
                .ledger_mut()
                .apply(&crate::ledger::LedgerInput::Adjust {
                    seq,
                    t,
                    account: adjust.account,
                    cash: adjust.cash,
                    base: adjust.base,
                })
                .ok()
        } else {
            None
        };
        match applied {
            Some(applied) => {
                out.extend(
                    applied
                        .entries
                        .into_iter()
                        .map(|e| VenueOutput::Core(CoreOutput::Posting(e))),
                );
                out.push(VenueOutput::AccountAdjusted(adjust));
            }
            None => out.push(VenueOutput::AccountAdjustRejected(adjust)),
        }
    }

    /// Applies dynamic external account creation (ADR 0019): registers the
    /// participant in the ledger and external session table, posts optional
    /// non-negative initial funding, and emits [`VenueOutput::AccountOpened`];
    /// refuses duplicate accounts, `max_sessions == 0`, or negative amounts
    /// with [`VenueOutput::AccountOpenRejected`].
    fn open_account(
        &mut self,
        seq: Seq,
        t: SimTime,
        open: AccountOpen,
        out: &mut Vec<VenueOutput>,
    ) {
        if self.accounts.contains(&open.account)
            || open.max_sessions == 0
            || open.cash < 0
            || open.base < 0
        {
            out.push(VenueOutput::AccountOpenRejected(open));
            return;
        }
        if self
            .exchange
            .ledger_mut()
            .add_participant(open.account)
            .is_err()
        {
            out.push(VenueOutput::AccountOpenRejected(open));
            return;
        }
        self.accounts.push(open.account);
        self.accounts.sort();
        self.accounts.dedup();
        self.sessions.add_external(open.account, open.max_sessions);
        if open.cash > 0 || open.base > 0 {
            match self
                .exchange
                .ledger_mut()
                .apply(&crate::ledger::LedgerInput::Adjust {
                    seq,
                    t,
                    account: open.account,
                    cash: open.cash,
                    base: open.base,
                }) {
                Ok(applied) => {
                    out.extend(
                        applied
                            .entries
                            .into_iter()
                            .map(|e| VenueOutput::Core(CoreOutput::Posting(e))),
                    );
                }
                Err(_) => {
                    out.push(VenueOutput::AccountOpenRejected(open));
                    return;
                }
            }
        }
        out.push(VenueOutput::AccountOpened(open));
    }

    /// Applies a position mode change (ADR 0028): refused for an account
    /// that is not external, and while it has an open derivative position,
    /// or a live order or an open trigger on a derivative: those on the spot
    /// book name no leg in either mode. The mode it has is accepted always.
    fn set_position_mode(&mut self, change: PositionModeChange) -> VenueOutput {
        let account = change.account;
        let ledger = self.exchange.ledger();
        let derivative = |id| {
            ledger
                .instrument_spec(id)
                .is_none_or(|s| s.spec().kind != InstrumentKind::Spot)
        };
        let refused = if !self.sessions.external_accounts().contains_key(&account) {
            Some(PositionModeReject::UnknownAccount)
        } else if ledger.is_hedged(account) == change.hedge {
            None
        } else if ledger.holds_derivatives(account) {
            Some(PositionModeReject::OpenPosition)
        } else if self
            .exchange
            .exchange()
            .table()
            .iter()
            .any(|e| e.account == account && derivative(e.instrument))
        {
            Some(PositionModeReject::LiveOrder)
        } else if self
            .triggers
            .open()
            .any(|(_, p)| p.account == account && derivative(p.instrument))
        {
            Some(PositionModeReject::OpenTrigger)
        } else {
            None
        };
        let reason = match refused {
            Some(reason) => Some(reason),
            None => self
                .exchange
                .ledger_mut()
                .set_hedged(account, change.hedge)
                .err()
                .map(|_| PositionModeReject::UnknownAccount),
        };
        match reason {
            None => VenueOutput::PositionModeChanged(change),
            Some(reason) => VenueOutput::PositionModeRejected { change, reason },
        }
    }

    fn step(
        &mut self,
        seq: Seq,
        t: SimTime,
        input: &VenueInput,
        out: &mut Vec<VenueOutput>,
    ) -> Result<(), String> {
        let text = |e: &dyn std::fmt::Display| e.to_string();
        match input {
            VenueInput::Stop => {}
            VenueInput::SpeedChange(k) => out.push(VenueOutput::SpeedChanged(*k)),
            VenueInput::AccountAdjust(adjust) => self.adjust(seq, t, *adjust, out),
            VenueInput::AccountOpen(open) => self.open_account(seq, t, *open, out),
            VenueInput::PositionMode(change) => out.push(self.set_position_mode(*change)),
            VenueInput::SessionOpen(open) => {
                let known = self.accounts.contains(&open.account);
                out.push(match self.sessions.open(*open, known) {
                    Ok(session) => VenueOutput::SessionOpened {
                        session,
                        account: open.account,
                    },
                    Err(reason) => VenueOutput::SessionOpenRejected {
                        account: open.account,
                        reason,
                    },
                });
            }
            VenueInput::SessionClose(close) => self.close_session(seq, *close, out)?,
            VenueInput::Trigger(command) => {
                let refused = self.trigger_refusal(command);
                let event = self.triggers.command(command, refused);
                if let TriggerEvent::Accepted { trigger, .. } = &event {
                    // The client id is the owner's from now on, for the
                    // child the trigger sends.
                    self.exchange
                        .exchange_mut()
                        .reserve_cl_ord_id(trigger.owner, trigger.cl_ord_id);
                }
                out.push(VenueOutput::Trigger(event));
            }
            VenueInput::Fundamental(value) => {
                self.fundamental = Some(*value);
                out.push(VenueOutput::Fundamental(*value));
            }
            VenueInput::Order(command) => {
                if let Some(rejected) = self.session_reject(command) {
                    out.push(VenueOutput::Core(rejected));
                    return Ok(());
                }
                if let CoreInput::Order(OrderCommand::MassCancel(m)) = command {
                    return self.mass_cancel(seq, m, out);
                }
                let command = &self.cross_session(command);
                let index = self.refs.index();
                let marks = &self.marks;
                let prices = move |id| FillPrices {
                    index,
                    mark: marks.get(&id).copied(),
                };
                let prices = &prices;
                out.extend(
                    self.exchange
                        .apply_admitted(seq, t, command, prices)
                        .into_iter()
                        .map(VenueOutput::Core),
                );
            }
            VenueInput::Step(step) => match step {
                VenueStep::Index => {
                    let event = self
                        .refs
                        .update_index(t, self.fundamental, self.exchange.exchange().router())
                        .map_err(|e| text(&e))?;
                    out.push(VenueOutput::Index(event));
                }
                VenueStep::Fixings => {
                    let fixed = self.refs.fix(t).map_err(|e| text(&e))?;
                    out.extend(fixed.into_iter().map(VenueOutput::Fixing));
                }
                VenueStep::Marks => {
                    let marks = self
                        .refs
                        .marks(t, self.exchange.exchange().router())
                        .map_err(|e| text(&e))?;
                    self.record_marks(&marks)?;
                    let grid = self.state.is_some();
                    let book = !self.refs.vol_events().is_empty();
                    if grid || book {
                        // Under `grid` the forward of every option expiry,
                        // and under `book` the volatility record of every
                        // expiry, are recorded once, in ascending expiry
                        // order, after the linear marks and before the
                        // option marks (ECON 6.3, 6.6.5); otherwise the
                        // X-M2 outputs stand.
                        let ledger = self.exchange.ledger();
                        let first_option = marks
                            .iter()
                            .position(|m| {
                                ledger.instrument_spec(m.instrument).is_some_and(|s| {
                                    matches!(s.spec().kind, InstrumentKind::Option { .. })
                                })
                            })
                            .unwrap_or(marks.len());
                        let (linear, options) = marks.split_at(first_option);
                        out.extend(linear.iter().copied().map(VenueOutput::Mark));
                        if grid {
                            out.extend(self.refs.forwards().iter().map(|(expiry, forward)| {
                                VenueOutput::Forward(ForwardEvent {
                                    t,
                                    expiry: *expiry,
                                    forward: *forward,
                                })
                            }));
                        }
                        out.extend(self.refs.vol_events().iter().copied().map(VenueOutput::Vol));
                        out.extend(options.iter().copied().map(VenueOutput::Mark));
                    } else {
                        out.extend(marks.into_iter().map(VenueOutput::Mark));
                    }
                }
                VenueStep::PremiumSample => {
                    self.funding
                        .sample(self.exchange.exchange().router(), self.refs.index())
                        .map_err(|e| text(&e))?;
                }
                VenueStep::Funding => {
                    let perps: Vec<InstrumentId> = self
                        .marks
                        .keys()
                        .copied()
                        .filter(|id| {
                            self.exchange
                                .ledger()
                                .instrument_spec(*id)
                                .is_some_and(|s| s.spec().kind == InstrumentKind::Perpetual)
                        })
                        .collect();
                    for perp in perps {
                        let mark = self
                            .marks
                            .get(&perp)
                            .copied()
                            .ok_or("perp without a mark")?;
                        let record = self
                            .funding
                            .fund(self.exchange.ledger(), perp, seq, t, mark)
                            .map_err(|e| text(&e))?;
                        self.exchange
                            .ledger_mut()
                            .apply(&record.input)
                            .map_err(|e| text(&e))?;
                        out.push(VenueOutput::Funding(record));
                    }
                }
                VenueStep::Expiry => {
                    if self.refs.fixings(t).is_some() {
                        let outcome =
                            expire(&mut self.exchange, &self.refs, &self.decimals, seq, t)
                                .map_err(|e| text(&e))?;
                        out.extend(outcome.outputs.into_iter().map(VenueOutput::Core));
                        // The expired instruments' triggers go with their
                        // resting orders (XM8-15a).
                        for id in &outcome.instruments {
                            let cancelled = self
                                .triggers
                                .cancel_instrument(*id, TriggerCancelReason::Expired);
                            out.extend(cancelled.into_iter().map(VenueOutput::Trigger));
                        }
                        out.push(VenueOutput::Expiry(outcome.record));
                        // Under `grid` the state is released (ECON 3.10);
                        // `declared` keeps the M2 behaviour and its goldens.
                        if self.state.is_some() {
                            release(&mut self.exchange, &mut self.refs, t, &outcome.instruments)
                                .map_err(|e| text(&e))?;
                            for id in &outcome.instruments {
                                self.marks.remove(id);
                                self.exchange
                                    .exchange_mut()
                                    .admission_mut()
                                    .remove_scenarios(*id);
                            }
                        }
                    }
                }
                VenueStep::Listing(listings) => self.list(listings, t, out)?,
                VenueStep::GridListing => {
                    let grid = self
                        .grid
                        .as_ref()
                        .ok_or_else(|| "a grid listing with no grid parameters".to_owned())?;
                    if self.state.is_some() {
                        return Err("the grid is listed once, at t_0".to_owned());
                    }
                    let refs = &self.refs;
                    let first = self.exchange.exchange().router().len();
                    // A carried option keeps its strike in its chain (ADR
                    // 0026), however far the chain is centred from it.
                    let keep: Vec<String> = self
                        .carried
                        .iter()
                        .map(|c| c.symbol.clone())
                        .chain(self.carried_legs.iter().map(|c| c.symbol.clone()))
                        .collect();
                    let (listings, chains) = grid_specs(grid, t, first, &keep, |expiry| {
                        refs.listing_centre(t, expiry, grid.window_at(expiry, t))
                            .map_err(|e| text(&e))
                    })
                    .map_err(|e| text(&e))?;
                    let state = GridState {
                        grid: grid.start_grid(t).map_err(|e| text(&e))?,
                        chains: chains.into_iter().map(|c| (c.expiry, c)).collect(),
                        refresh_series: 0,
                        t0: t,
                    };
                    let from = out.len();
                    self.list_grid(listings, t, out)?;
                    self.state = Some(state);
                    self.carry(seq, t, from, out)?;
                }
                VenueStep::GridLifecycle => self.grid_lifecycle(t, out)?,
                VenueStep::Collateral => {
                    let accounts = self.accounts.clone();
                    let mut stressed = Vec::new();
                    let tests_loss = self
                        .exchange
                        .exchange()
                        .admission()
                        .rule()
                        .cancels_unpayable_losses();
                    let mut views = Vec::new();
                    for account in accounts {
                        let prices = Published {
                            index: self.refs.index(),
                            marks: &self.marks,
                        };
                        // An evaluation site: read through the records.
                        let previous = self.exchange.exchange().admission().state(account);
                        let view = self
                            .exchange
                            .pm_view(account, &prices, &self.margin, previous)
                            .map_err(|e| text(&e))?;
                        // The published state is the canonical one (ECON 11.1).
                        self.exchange
                            .exchange_mut()
                            .admission_mut()
                            .set_state(account, view.state);
                        if view.state != AccountState::Healthy {
                            stressed.push(account);
                        }
                        if tests_loss {
                            views.push(view);
                        }
                        out.push(VenueOutput::Collateral(view));
                    }
                    self.cancel_stressed(seq, &stressed, out)?;
                    if tests_loss {
                        self.cancel_unpayable(seq, &views, out)?;
                    }
                    self.time_bankrupt(t, &stressed)?;
                    self.schedule_liquidation(t, &stressed, out)?;
                }
                VenueStep::Liquidation => self.liquidate(seq, t, out)?,
            },
        }
        Ok(())
    }
}

/// Sub-step 2.9 (ADR 0014 sections 2 to 4; XM3-11a).
impl Venue {
    /// True if a stressed account has work for 2.9 (CORE 8.3.4): a
    /// derivative position, a resting order, base to sell, or debt while
    /// the fund it may draw is positive.
    fn has_work(&self, account: AccountId) -> bool {
        let ledger = self.exchange.ledger();
        let positions = ledger.positions().iter().any(|((a, id), p)| {
            *a == account
                && p.q != 0
                && ledger
                    .instrument_spec(*id)
                    .is_some_and(|s| s.spec().kind != InstrumentKind::Spot)
        });
        let orders = self
            .exchange
            .exchange()
            .table()
            .iter()
            .any(|e| e.account == account);
        let base = ledger
            .balance(
                crate::ledger::LedgerAccount::Participant(account),
                crate::ledger::Asset::Base,
            )
            .is_ok_and(|b| b > 0);
        let debt = ledger
            .balance(
                crate::ledger::LedgerAccount::Participant(account),
                crate::ledger::Asset::Quote,
            )
            .is_ok_and(|c| c < 0)
            && self.fund_for(account).is_ok_and(|f| f > 0);
        positions || orders || base || debt
    }

    /// QA N25, under `xynthex-m2/3` and `/4`: after the views of 2.8, every
    /// resting order of a `stressed` account (not `Healthy`) that is not
    /// risk-reducing is cancelled (`CancelReason::ReduceOnly`), as the gate
    /// would now refuse it. A fill of a resting order is never checked
    /// again (the maker's fill is the taker's too), so an order the account
    /// could afford at its admission would otherwise still fill after the
    /// marks moved against it, and deepen the loss of an account that may
    /// only reduce risk (with liquidation off, as in the `serve` presets,
    /// nothing else would cancel it). Kept, in `OrderId` order: a spot
    /// sell (covered by the XYZ held) and an order that passes the ECON 11.2
    /// per-instrument test against the position and the account's reducing
    /// orders kept before it. The cancels go by account, instrument and
    /// `OrderId`, then the L2 deltas; nothing is read under another rule.
    fn cancel_stressed(
        &mut self,
        seq: Seq,
        stressed: &[AccountId],
        out: &mut Vec<VenueOutput>,
    ) -> Result<(), String> {
        if stressed.is_empty()
            || !self
                .exchange
                .exchange()
                .admission()
                .rule()
                .cancels_when_stressed()
        {
            return Ok(());
        }
        let ledger = self.exchange.ledger();
        let mut used: BTreeMap<(AccountId, InstrumentId), u64> = BTreeMap::new();
        let mut cancel: Vec<(AccountId, InstrumentId, xynthex_types::OrderId)> = Vec::new();
        for e in self.exchange.exchange().table().iter() {
            if !stressed.contains(&e.account) {
                continue;
            }
            let kind = ledger
                .instrument_spec(e.instrument)
                .ok_or_else(|| format!("a resting order on an unknown instrument {}", e.id))?
                .spec()
                .kind;
            if kind == InstrumentKind::Spot && e.side == Side::Sell {
                continue;
            }
            let reducing = used.entry((e.account, e.instrument)).or_insert(0);
            let risk = crate::ledger::collateral::OrderRisk {
                instrument: e.instrument,
                side: match e.side {
                    Side::Buy => crate::ledger::Side::Buy,
                    Side::Sell => crate::ledger::Side::Sell,
                },
                qty: e.leaves.0,
                price: e.limit,
            };
            if ledger
                .is_risk_reducing(e.account, &risk, *reducing)
                .map_err(|err| err.to_string())?
            {
                *reducing += e.leaves.0;
            } else {
                cancel.push((e.account, e.instrument, e.id));
            }
        }
        self.cancel_reduce_only(seq, cancel, out)
    }

    /// QA N32, under `xynthex-m2/4`: after the cancels of
    /// [`Venue::cancel_stressed`], the resting orders whose loss against the
    /// mark their account can no longer pay are cancelled
    /// (`CancelReason::ReduceOnly`), in every state: a fill of a resting
    /// order is never checked again, and one admitted while the account
    /// could pay its loss would otherwise take the account below zero after
    /// the collateral fell. The test is the gate's
    /// ([`crate::risk::Gate::check_loss`]), in `OrderId` order: an order is
    /// kept if the budget, less the losses of the orders kept before it,
    /// covers its loss and largest fee, so an order the gate has just
    /// admitted is kept at the same marks. An order at the mark or better
    /// costs a comparison of ticks. `views` are the views of this step.
    fn cancel_unpayable(
        &mut self,
        seq: Seq,
        views: &[CollateralView],
        out: &mut Vec<VenueOutput>,
    ) -> Result<(), String> {
        let text = |e: crate::ledger::LedgerError| e.to_string();
        let ledger = self.exchange.ledger();
        let prices = Published {
            index: self.refs.index(),
            marks: &self.marks,
        };
        // Each instrument's last buy and sell tick with no loss.
        let mut at_mark: BTreeMap<InstrumentId, Option<(u128, u128)>> = BTreeMap::new();
        let mut kept: BTreeMap<AccountId, i128> = BTreeMap::new();
        let mut cancel = Vec::new();
        for e in self.exchange.exchange().table().iter() {
            let ticks = at_mark.entry(e.instrument).or_insert_with(|| {
                let spec = ledger.instrument_spec(e.instrument)?.spec();
                let mark = match spec.kind {
                    InstrumentKind::Spot => prices.index(),
                    _ => prices.mark(e.instrument)?,
                };
                crate::risk::mark_tick(mark, spec.tick, Side::Buy).zip(crate::risk::mark_tick(
                    mark,
                    spec.tick,
                    Side::Sell,
                ))
            });
            let Some((buy, sell)) = *ticks else {
                continue;
            };
            let loses = match e.side {
                Side::Buy => e.limit.0 > buy,
                Side::Sell => e.limit.0 < sell,
            };
            if !loses {
                continue;
            }
            let risk = crate::risk::risk_of(e);
            let loss = ledger.order_loss(&risk, &prices).map_err(text)?;
            if loss == 0 {
                continue;
            }
            let Some(view) = views.iter().find(|v| v.account == e.account) else {
                continue;
            };
            let fee = ledger
                .max_fee(e.instrument, e.limit, e.leaves, prices.index())
                .map_err(text)?
                .get();
            let spent = kept.entry(e.account).or_insert(0);
            let with = spent.checked_add(loss).ok_or("order loss overflow")?;
            let cost = with.checked_add(fee).ok_or("order loss overflow")?;
            if ledger.loss_budget(view, &risk).map_err(text)? >= cost {
                *spent = with;
            } else {
                cancel.push((e.account, e.instrument, e.id));
            }
        }
        self.cancel_reduce_only(seq, cancel, out)
    }

    /// Cancels `cancel` with reason `ReduceOnly`, by account, instrument and
    /// `OrderId`.
    fn cancel_reduce_only(
        &mut self,
        seq: Seq,
        mut cancel: Vec<(AccountId, InstrumentId, xynthex_types::OrderId)>,
        out: &mut Vec<VenueOutput>,
    ) -> Result<(), String> {
        if cancel.is_empty() {
            return Ok(());
        }
        cancel.sort_unstable();
        let ids: Vec<_> = cancel.into_iter().map(|(_, _, id)| id).collect();
        let cancels =
            self.exchange
                .exchange_mut()
                .cancel_orders(seq, &ids, CancelReason::ReduceOnly);
        if let Some(o) = cancels.iter().find(|o| o.is_fatal()) {
            return Err(format!("a collateral view's cancel failed: {o:?}"));
        }
        out.extend(cancels.into_iter().map(VenueOutput::Core));
        Ok(())
    }

    /// The trigger, after the views of 2.8: every account whose view is not
    /// `Healthy` and that has work is due, in id order, and enters
    /// liquidation. An account back to `Healthy` leaves it, taped as
    /// `Ended` with outcome `Recovered` (QA N35), in id order, first.
    fn schedule_liquidation(
        &mut self,
        t: SimTime,
        stressed: &[AccountId],
        out: &mut Vec<VenueOutput>,
    ) -> Result<(), String> {
        let Some(params) = self.liquidation else {
            return Ok(());
        };
        let healed: Vec<AccountId> = self
            .in_liquidation
            .iter()
            .copied()
            .filter(|a| !stressed.contains(a))
            .collect();
        for account in healed {
            self.in_liquidation.remove(&account);
            self.earmark(account, 0, out);
            out.push(VenueOutput::Liquidation(LiquidationRecord::Ended {
                account,
                outcome: Outcome::Recovered,
            }));
        }
        let mut due: Vec<AccountId> = stressed
            .iter()
            .copied()
            .filter(|a| self.has_work(*a))
            .collect();
        due.sort_unstable();
        due.dedup();
        if due.is_empty() {
            return Ok(());
        }
        self.in_liquidation.extend(due.iter().copied());
        self.due.clone_from(&due);
        out.push(VenueOutput::Liquidation(LiquidationRecord::Due(
            due.clone(),
        )));
        // An account due for liquidation loses its triggers, as its resting
        // orders (XM8-15a), in account order; as those, a trigger that only
        // reduces a position stays while the pass can close nothing.
        let scarce = self.fund_is_scarce(params)?;
        for account in due {
            let reason = TriggerCancelReason::Liquidation;
            let cancelled = if self.keeps_reducing(t, account, scarce, params)? {
                self.triggers
                    .cancel_account_but_reduce_only(account, reason)
            } else {
                self.triggers.cancel_account(account, reason)
            };
            out.extend(cancelled.into_iter().map(VenueOutput::Trigger));
        }
        Ok(())
    }

    /// True when the coming pass of a due `account` can close nothing (QA
    /// N33), so its risk-reducing orders and triggers stay: cancelling them
    /// at every view would only stop the account from closing by itself.
    /// Only under a rule whose views have already cancelled the orders that
    /// are not risk-reducing. The answer at 2.8 is the one at 2.9: no book,
    /// mark or balance changes between them.
    fn keeps_reducing(
        &self,
        t: SimTime,
        account: AccountId,
        scarce: bool,
        params: LiquidationParams,
    ) -> Result<bool, String> {
        let rule = self.exchange.exchange().admission().rule();
        if !rule.cancels_when_stressed() {
            return Ok(false);
        }
        let view = self.margin_view(account)?;
        let shortfall = self.shortfall(account, params.max_slippage)?;
        let mut positions = false;
        for p in view
            .positions
            .iter()
            .filter(|p| p.kind != InstrumentKind::Spot && !p.contracts.is_zero())
        {
            positions = true;
            if self.is_active(p.instrument) && !self.closing_levels(p, params)?.1.is_empty() {
                return Ok(false);
            }
        }
        // The residual acts: a draw on the fund, or auto-deleveraging.
        let sellable = self.sellable(account);
        let closes = match params.bankrupt_wait {
            None => shortfall > self.fund_for(account)?,
            Some(wait) => shortfall > 0 && (scarce || self.is_overdue(account, t, wait)),
        };
        if positions && closes || !positions && shortfall > 0 && !sellable {
            return Ok(false);
        }
        let Some(spot) = self.active_spot().filter(|_| sellable) else {
            return Ok(true);
        };
        let limit = self.spot_limit(spot, params)?;
        let best = self.levels(spot, Side::Sell, 1)?;
        Ok(best.first().is_none_or(|(price, _)| *price < limit))
    }

    /// True if `instrument` trades.
    fn is_active(&self, instrument: InstrumentId) -> bool {
        self.exchange
            .exchange()
            .router()
            .slot(instrument)
            .is_some_and(|s| s.status == crate::router::InstrumentStatus::Active)
    }

    /// The spot book, if it trades.
    fn active_spot(&self) -> Option<InstrumentId> {
        let router = self.exchange.exchange().router();
        (0..router.len()).find_map(|i| {
            let id = InstrumentId(u32::try_from(i).ok()?);
            (router.slot(id)?.spec.spec().kind == InstrumentKind::Spot && self.is_active(id))
                .then_some(id)
        })
    }

    /// The limit of a spot sale, `I_t * (1 - max_slippage)` rounded up to a
    /// tick.
    fn spot_limit(&self, spot: InstrumentId, params: LiquidationParams) -> Result<Ticks, String> {
        let spec = self
            .exchange
            .ledger()
            .instrument_spec(spot)
            .ok_or("the spot instrument has no spec")?;
        let floor = Decimal::ONE
            .checked_sub(params.max_slippage)
            .and_then(|f| self.refs.index().checked_mul(f))
            .ok_or("spot sale limit overflow")?;
        ticks_up(floor, spec.spec().tick)
    }

    /// The slippage cap of the order that closes `p` and the visible levels
    /// within it, best first, at most `max_levels`.
    fn closing_levels(
        &self,
        p: &PositionLine,
        params: LiquidationParams,
    ) -> Result<(Decimal, Vec<margin_rs::liquidation::LiquidityLevel>), String> {
        let spec = self
            .exchange
            .ledger()
            .instrument_spec(p.instrument)
            .ok_or("a position on an unknown instrument")?
            .spec();
        let side = if p.contracts > Decimal::ZERO {
            Side::Sell
        } else {
            Side::Buy
        };
        let index = matches!(p.kind, InstrumentKind::Option { .. }).then(|| self.refs.index());
        let mark = p.mark.ok_or("a position without a mark")?;
        let cap = slippage_cap(side, mark, spec.tick, index, params.slippage_of(p.kind))
            .ok_or("slippage cap overflow")?;
        let mut levels = Vec::new();
        for (price, lots) in self.levels(p.instrument, side, params.max_levels)? {
            let price = Decimal::from(price.0)
                .checked_mul(spec.tick)
                .ok_or("level price overflow")?;
            let within = match side {
                Side::Sell => price >= cap,
                Side::Buy => price <= cap,
            };
            if !within {
                break;
            }
            levels.push(margin_rs::liquidation::LiquidityLevel {
                price,
                contracts: Decimal::from(lots)
                    .checked_mul(spec.lot)
                    .ok_or("level size overflow")?,
            });
        }
        Ok((cap, levels))
    }

    /// The checks of a session's command before admission (gateway.md
    /// 5.4): the session is open, and a new order is for its account.
    /// `None` for a command that passes them, or that is not a session's.
    fn session_reject(&self, command: &CoreInput) -> Option<CoreOutput> {
        let CoreInput::Order(cmd) = command;
        let owner = match cmd {
            OrderCommand::New(o) => o.owner,
            OrderCommand::Cancel(c) => c.owner,
            OrderCommand::Replace(r) => r.owner,
            OrderCommand::MassCancel(m) => m.owner,
        };
        let Owner::Session(session) = owner else {
            return None;
        };
        let account = self.sessions.open_account(session);
        match (cmd, account) {
            (OrderCommand::New(o), None) => Some(CoreOutput::Rejected {
                owner,
                cl_ord_id: o.cl_ord_id,
                reason: RejectReason::SessionNotOpen,
            }),
            (OrderCommand::New(o), Some(a)) if a != o.account => Some(CoreOutput::Rejected {
                owner,
                cl_ord_id: o.cl_ord_id,
                reason: RejectReason::SessionAccountMismatch,
            }),
            (OrderCommand::Cancel(c), None) => Some(CoreOutput::CancelRejected {
                owner,
                order: c.order,
                reason: CancelReject::SessionNotOpen,
            }),
            (OrderCommand::Replace(r), None) => Some(CoreOutput::ReplaceRejected {
                owner,
                order: r.order,
                reason: ReplaceReject::SessionNotOpen,
            }),
            (OrderCommand::MassCancel(m), None) => Some(CoreOutput::MassCancelRejected {
                command: *m,
                reason: CancelReject::SessionNotOpen,
            }),
            // Another account than the session's: none of its orders is
            // the sender's.
            (OrderCommand::MassCancel(m), Some(a)) if a != m.account => {
                Some(CoreOutput::MassCancelRejected {
                    command: *m,
                    reason: CancelReject::NotOwner,
                })
            }
            _ => None,
        }
    }

    /// A session's cancel by `OrderId` of a resting order of another
    /// session of the same account (CORE 5.2 as amended; gateway.md 5.4)
    /// is applied as that order's owner's cancel; every other command is
    /// unchanged, so the core's own check decides `NotOwner`.
    fn cross_session(&self, command: &CoreInput) -> CoreInput {
        let CoreInput::Order(OrderCommand::Cancel(c)) = command else {
            return *command;
        };
        let Owner::Session(session) = c.owner else {
            return *command;
        };
        let Some(account) = self.sessions.open_account(session) else {
            return *command;
        };
        match self.exchange.exchange().table().get(c.order) {
            Some(e)
                if e.account == account
                    && e.owner != c.owner
                    && matches!(e.owner, Owner::Session(_)) =>
            {
                CoreInput::Order(OrderCommand::Cancel(crate::orders::CancelOrder {
                    owner: e.owner,
                    order: c.order,
                }))
            }
            _ => *command,
        }
    }

    /// A session close (class 3; gateway.md 5.5): with cancel on
    /// disconnect, the session's resting orders are cancelled in
    /// `(InstrumentId, OrderId)` order with reason `SessionClose`, then the
    /// L2 deltas of every touched level; with or without the flag, the
    /// session's open triggers are cancelled in id order with reason
    /// `SessionClosed` (XM8-15b); then
    /// `SessionClosed`, whose `cancelled` counts the orders only. A close of a
    /// session that is not open is a taped `SessionCloseRejected`.
    fn close_session(
        &mut self,
        seq: Seq,
        close: SessionClose,
        out: &mut Vec<VenueOutput>,
    ) -> Result<(), String> {
        let Some((_, cancel)) = self.sessions.close(close.session) else {
            out.push(VenueOutput::SessionCloseRejected {
                session: close.session,
            });
            return Ok(());
        };
        let mut cancelled = 0_u32;
        if cancel {
            let owner = Owner::Session(close.session);
            let mut resting: Vec<(InstrumentId, xynthex_types::OrderId)> = self
                .exchange
                .exchange()
                .table()
                .iter()
                .filter(|e| e.owner == owner)
                .map(|e| (e.instrument, e.id))
                .collect();
            resting.sort_unstable();
            let ids: Vec<_> = resting.iter().map(|(_, id)| *id).collect();
            cancelled = u32::try_from(ids.len())
                .map_err(|_| "session close cancel count overflow".to_owned())?;
            if !ids.is_empty() {
                let cancels = self.exchange.exchange_mut().cancel_orders(
                    seq,
                    &ids,
                    CancelReason::SessionClose,
                );
                session_fatal_free(&cancels)?;
                out.extend(cancels.into_iter().map(VenueOutput::Core));
            }
        }
        // Every close cancels the session's triggers, with or without the
        // flag: a closed session's trigger can never send its child.
        out.extend(
            self.triggers
                .cancel_owner(
                    Owner::Session(close.session),
                    TriggerCancelReason::SessionClosed,
                )
                .into_iter()
                .map(VenueOutput::Trigger),
        );
        // A closed session sends nothing again (`SessionNotOpen` comes
        // first): its client ids and rate window can never be read.
        self.exchange.exchange_mut().forget_session(close.session);
        self.exchange
            .exchange_mut()
            .admission_mut()
            .forget_owner(crate::orders::Owner::Session(close.session));
        out.push(VenueOutput::SessionClosed {
            session: close.session,
            reason: close.reason,
            cancelled,
        });
        Ok(())
    }

    /// Sub-step 2.9: phase 1 cancels every resting order of the due
    /// accounts, by account, instrument and order id; then, per account in
    /// id order, the reassessment, the spot sale, the plan and the residual.
    fn liquidate(
        &mut self,
        seq: Seq,
        t: SimTime,
        out: &mut Vec<VenueOutput>,
    ) -> Result<(), String> {
        let params = self
            .liquidation
            .ok_or_else(|| "a liquidation step with liquidation off".to_owned())?;
        // margin-rs orders the plan largest maintenance first itself and has
        // no ordering option: any other `liq.order` is refused before a
        // cancel or a sale (ADR 0014 section 4.1).
        if params.order != crate::liquidation::Order::LargestMm {
            return Err(format!(
                "liq.order {} needs a margin-rs ordering option",
                params.order.as_str()
            ));
        }
        if params.target == Target::MaintenanceBuffer
            && self.exchange.exchange().admission().rule().pm().is_some()
        {
            return Err("liq.target maintenance buffer needs an M2 rule".to_owned());
        }
        let due = std::mem::take(&mut self.due);
        if due.is_empty() {
            return Err("a liquidation step with no account due".to_owned());
        }
        let mut cleared = BTreeSet::new();
        let scarce = self.fund_is_scarce(params)?;
        for account in &due {
            if !self.keeps_reducing(t, *account, scarce, params)? {
                cleared.insert(*account);
            }
        }
        let mut resting: Vec<(AccountId, InstrumentId, crate::orders::OrderEntry)> = self
            .exchange
            .exchange()
            .table()
            .iter()
            .filter(|e| cleared.contains(&e.account))
            .map(|e| (e.account, e.instrument, *e))
            .collect();
        resting.sort_unstable_by_key(|(a, i, e)| (*a, *i, e.id));
        let ids: Vec<_> = resting.iter().map(|(_, _, e)| e.id).collect();
        let mut core = 0_u32;
        if !ids.is_empty() {
            let cancels =
                self.exchange
                    .exchange_mut()
                    .cancel_orders(seq, &ids, CancelReason::Liquidation);
            core = count(core, cancels.len())?;
            fatal_free(&cancels)?;
            out.extend(cancels.into_iter().map(VenueOutput::Core));
        }
        // Under `liq.bankrupt_wait` the residuals come after every pass, so
        // the fund is shared on what all of them left (section 5.1).
        let mut left = Vec::new();
        for account in due {
            let passed = self.pass(seq, t, account, params, &mut core, out)?;
            let outcome = match passed {
                Pass::Ended(outcome) => Some(outcome),
                Pass::Left { planned } if params.bankrupt_wait.is_some() => {
                    left.push((account, planned));
                    None
                }
                Pass::Left { planned: false } => Some(Outcome::PlanUnavailable),
                Pass::Left { planned: true } => {
                    Some(self.residual(seq, t, account, params.max_slippage, &mut core, out)?)
                }
            };
            core = count(core, self.trim_legs(seq, None, out)?)?;
            if let Some(outcome) = outcome {
                self.end_pass(account, outcome, out);
            }
        }
        if let Some(wait) = params.bankrupt_wait {
            let shares = self.fund_shares(params.max_slippage)?;
            for (account, planned) in left {
                let may_close = cleared.contains(&account)
                    && (shares.scarce || self.is_overdue(account, t, wait));
                let outcome = self.shared_residual(
                    seq,
                    t,
                    account,
                    may_close,
                    &shares,
                    params.max_slippage,
                    &mut core,
                    out,
                )?;
                core = count(core, self.trim_legs(seq, None, out)?)?;
                let outcome = if outcome == Outcome::Open && !planned {
                    Outcome::PlanUnavailable
                } else {
                    outcome
                };
                self.end_pass(account, outcome, out);
            }
        }
        Ok(())
    }

    /// Ends the pass of `account`, taped.
    fn end_pass(&mut self, account: AccountId, outcome: Outcome, out: &mut Vec<VenueOutput>) {
        if outcome == Outcome::Recovered {
            // A recovered account releases its earmark (section 4).
            self.earmark(account, 0, out);
        }
        if outcome.ends() {
            self.in_liquidation.remove(&account);
            if outcome != Outcome::Recovered {
                // Nothing is left to close, so nothing to time.
                self.bankrupt.remove(&account);
            }
        }
        out.push(VenueOutput::Liquidation(LiquidationRecord::Ended {
            account,
            outcome,
        }));
    }

    /// One account's pass after phase 1, up to its residual.
    fn pass(
        &mut self,
        seq: Seq,
        t: SimTime,
        account: AccountId,
        params: LiquidationParams,
        core: &mut u32,
        out: &mut Vec<VenueOutput>,
    ) -> Result<Pass, String> {
        let view = self.margin_view(account)?.view;
        out.push(VenueOutput::Liquidation(LiquidationRecord::Started(view)));
        if view.state == AccountState::Healthy {
            return Ok(Pass::Ended(Outcome::Recovered));
        }
        self.spot_sale(seq, t, &view, params, core, out)?;
        let after = self.margin_view(account)?;
        let healthy = after.view.state == AccountState::Healthy;
        if healthy && after.view.collateral >= target_mm(&after.view, params)? {
            return Ok(Pass::Ended(Outcome::Recovered));
        }
        let derivatives = |m: &MarginView| {
            m.positions
                .iter()
                .filter(|p| p.kind != InstrumentKind::Spot)
                .count()
        };
        let planned =
            derivatives(&after) == 0 || self.plan(seq, t, &after, params, core, out)? || healthy;
        Ok(Pass::Left { planned })
    }

    /// The spot sale (ADR 0014 section 3): an IOC sell of base at a limit
    /// `I_t * (1 - max_slippage)` rounded up to a tick, sized from the
    /// visible bids at or above it to cover `max(mm - collateral, -cash)`
    /// net of the maximum fee per lot ([`spot_sale_size`]).
    fn spot_sale(
        &mut self,
        seq: Seq,
        t: SimTime,
        view: &CollateralView,
        params: LiquidationParams,
        core: &mut u32,
        out: &mut Vec<VenueOutput>,
    ) -> Result<(), String> {
        let text = |e: &dyn std::fmt::Display| e.to_string();
        let need = target_mm(view, params)?
            .checked_sub(view.collateral)
            .ok_or("liquidation need overflow")?
            .max(
                view.cash_usdc
                    .checked_neg()
                    .ok_or("liquidation need overflow")?,
            );
        let Ok(holding) = u64::try_from(view.xyz) else {
            return Ok(());
        };
        if need <= 0 || holding == 0 {
            return Ok(());
        }
        let Some(spot) = self.active_spot() else {
            return Ok(());
        };
        let limit = self.spot_limit(spot, params)?;
        let index = self.refs.index();
        let ledger = self.exchange.ledger();
        let spec = ledger
            .instrument_spec(spot)
            .ok_or("the spot instrument has no spec")?;
        let mut bids = Vec::new();
        for (price, lots) in self.levels(spot, Side::Sell, params.max_levels)? {
            if price < limit {
                break;
            }
            let cash = spec.cash(price, Lots(1)).map_err(|e| text(&e))?.get();
            let fee = ledger
                .max_fee(spot, price, Lots(1), index)
                .map_err(|e| text(&e))?
                .get();
            bids.push((
                price,
                lots,
                cash.checked_sub(fee).ok_or("spot proceeds overflow")?,
            ));
        }
        let max_qty = spec.spec().max_qty.0;
        let Some(qty) = spot_sale_size(need, holding, max_qty, &bids)? else {
            return Ok(());
        };
        self.submit(
            seq,
            t,
            view.account,
            spot,
            Side::Sell,
            Lots(qty),
            limit,
            core,
            out,
        )
    }

    /// The visible opposite levels a closing order of `side` meets, best
    /// first, at most `max_levels`: `(price, lots)`.
    fn levels(
        &self,
        instrument: InstrumentId,
        side: Side,
        max_levels: u32,
    ) -> Result<Vec<(Ticks, u64)>, String> {
        let slot = self
            .exchange
            .exchange()
            .router()
            .slot(instrument)
            .ok_or("liquidity of an unknown instrument")?;
        let depth = usize::try_from(max_levels).map_err(|e| e.to_string())?;
        let snapshot = match &slot.book {
            crate::router::Book::Linear(book) => book.snapshot(depth),
            crate::router::Book::Leaf(leaf) => leaf.snapshot(depth),
            crate::router::Book::Released(_) => {
                return Err("liquidity of a released book".to_owned());
            }
        }
        .map_err(|e| format!("book snapshot: {e:?}"))?;
        let levels = match side {
            Side::Sell => &snapshot.bids,
            Side::Buy => &snapshot.asks,
        };
        Ok(levels
            .iter()
            .take(depth)
            .map(|l| (Ticks(l.price().as_u128()), l.visible_quantity().as_u64()))
            .filter(|(_, q)| *q > 0)
            .collect())
    }

    /// The margin-rs plan of the derivative positions (ADR 0014 section 4):
    /// the core rule (`xynthex-m2/1`, [`crate::plan_margin`]), the visible
    /// liquidity within the slippage cap from each mark, each instrument's
    /// taker rate, the free fund as the loss budget, one lot as the step;
    /// each reduce intent is checked and sent as a privileged IOC. False
    /// when margin-rs needs more evaluations than its search budget: no
    /// order is sent (`PlanUnavailable`).
    fn plan(
        &mut self,
        seq: Seq,
        t: SimTime,
        view: &MarginView,
        params: LiquidationParams,
        core: &mut u32,
        out: &mut Vec<VenueOutput>,
    ) -> Result<bool, String> {
        use margin_rs::liquidation::{
            CloseoutIntent, CloseoutTarget, LiquidationAccount, LiquidationPolicy, plan_liquidation,
        };
        let margin = |e: margin_rs::MarginError| format!("margin-rs: {e}");
        let ledger = self.exchange.ledger();
        let dp = ledger.cash_quantum().dp();
        let usdc = margin_rs::Asset::new("USDC").map_err(margin)?;
        let derivative = |k: InstrumentKind| !matches!(k, InstrumentKind::Spot);
        // Only positions in Active instruments enter the plan (ADR 0014
        // section 4 step 3). The collateral term of the others (the upnl of
        // a future or perp, the value of a short option) moves into the
        // plan's cash, so its collateral stays the account's.
        let mut cash = view.view.cash_usdc;
        let mut kept = view.clone();
        kept.positions.clear();
        for p in view.positions.iter().filter(|p| derivative(p.kind)) {
            if self.is_active(p.instrument) {
                kept.positions.push(*p);
            } else {
                let mark = p.mark.ok_or("a position without a mark")?;
                let term = if matches!(p.kind, InstrumentKind::Option { .. }) {
                    let lots =
                        exact_units(p.contracts.abs(), lot_of(ledger, p.instrument)?, "lots")?;
                    let q = i64::try_from(lots).map_err(|e| e.to_string())?;
                    let q = if p.contracts < Decimal::ZERO { -q } else { q };
                    ledger
                        .value(p.instrument, q, mark)
                        .map_err(|e| e.to_string())?
                        .min(0)
                } else {
                    ledger
                        .upnl(view.view.account, p.instrument, mark)
                        .map_err(|e| e.to_string())?
                        .get()
                };
                cash = cash.checked_add(term).ok_or("plan cash overflow")?;
            }
        }
        if kept.positions.is_empty() {
            return Ok(true);
        }
        let view = &kept;
        let exposure =
            crate::margin_view::exposure(view, "xvenue", &usdc, derivative).map_err(margin)?;
        let mut basis = BTreeMap::new();
        let mut liquidity = BTreeMap::new();
        let mut by_id = BTreeMap::new();
        let mut fee_rates = BTreeMap::new();
        let mut lots = BTreeMap::new();
        let mut step = None;
        for p in view.positions.iter().filter(|p| derivative(p.kind)) {
            let id = crate::margin_view::instrument_id(p.instrument).map_err(margin)?;
            basis.insert(id.clone(), Decimal::from_i128_with_scale(p.basis, dp));
            let spec = ledger
                .instrument_spec(p.instrument)
                .ok_or("a position on an unknown instrument")?
                .spec();
            let fees = ledger
                .fee_schedule(p.instrument)
                .ok_or("a position without a fee schedule")?;
            // Each instrument's maximum taker rate (ECON 10.4), so the
            // simulated fees are never below the booked ones.
            let rate = fees
                .taker_bps
                .checked_div(Decimal::from(10_000))
                .ok_or("fee rate overflow")?;
            fee_rates.insert(id.clone(), rate);
            lots.insert(id.clone(), (p.instrument, spec.lot));
            step = Some(step.map_or(spec.lot, |s: Decimal| s.min(spec.lot)));
            let (cap, levels) = self.closing_levels(p, params)?;
            let offered = !levels.is_empty();
            if offered {
                liquidity.insert(id.clone(), levels);
            }
            by_id.insert(
                id,
                Offer {
                    instrument: p.instrument,
                    tick: spec.tick,
                    lot: spec.lot,
                    held: p.contracts,
                    cap,
                    offered,
                },
            );
        }
        let account = LiquidationAccount {
            view: exposure,
            basis,
            cash: Decimal::from_i128_with_scale(cash, dp),
            resting_orders: Vec::new(),
        };
        // The loss budget `B` is the free balance of the fund (section 4
        // step 3 and the earmark).
        let budget = self.fund_for(view.view.account)?.max(0);
        let policy = LiquidationPolicy {
            target: match params.target {
                Target::Maintenance | Target::MaintenanceBuffer => CloseoutTarget::Maintenance,
                Target::Initial => CloseoutTarget::Initial,
                Target::Flat => CloseoutTarget::Flat,
            },
            fee_rate: Decimal::ZERO,
            fee_rates,
            loss_budget: Some(Decimal::from_i128_with_scale(budget, dp)),
            contract_step: step.ok_or("a plan with no derivative position")?,
        };
        let prices = Published {
            index: self.refs.index(),
            marks: &self.marks,
        };
        // The plan's target is the 2.8 view's: under `xynthex-m2/1` to `/4`
        // the ledger's own position margins, under
        // `xynthex-scenario-pm/1` the scenario figures (margin-rs
        // `scenario-pm/2`) with the scenario values of the marks of `t`.
        let gate = self.exchange.exchange().admission();
        let rule_id = gate.rule().id();
        let planned = match gate.rule() {
            crate::scenario_margin::MarginRule::M2
            | crate::scenario_margin::MarginRule::M2V2
            | crate::scenario_margin::MarginRule::M2V3
            | crate::scenario_margin::MarginRule::M2V4 => {
                let version = gate.rule().m2_version().unwrap_or(1);
                let rule = crate::plan_margin::CoreMargin::new(
                    ledger,
                    &prices,
                    &self.margin,
                    dp,
                    lots,
                    version,
                    buffer_of(params.target),
                )
                .map_err(margin)?;
                plan_liquidation(&rule, &account, &liquidity, &policy)
            }
            crate::scenario_margin::MarginRule::ScenarioPm(pm) => {
                let mut held = Vec::new();
                for p in view.positions.iter().filter(|p| derivative(p.kind)) {
                    held.push((
                        p.instrument,
                        p.kind,
                        p.mark.ok_or("a position without a mark")?,
                    ));
                }
                let rule = crate::scenario_margin::plan_rule(
                    ledger,
                    &held,
                    prices.index(),
                    pm,
                    gate.scenarios(),
                )
                .map_err(|e| e.to_string())?;
                plan_liquidation(&rule, &account, &liquidity, &policy)
            }
        };
        let Some(plan) = available(planned)? else {
            return Ok(false);
        };
        let mut orders = Vec::new();
        for intent in plan.intents().map_err(margin)? {
            let CloseoutIntent::Reduce {
                instrument,
                side,
                contracts,
                limit_price,
            } = intent
            else {
                return Err("a plan cancel after phase 1".to_owned());
            };
            let offer = by_id
                .get(&instrument)
                .ok_or("a plan order on an instrument outside the view")?;
            orders.push(check_intent(offer, side, contracts, limit_price)?);
        }
        out.push(VenueOutput::Liquidation(LiquidationRecord::Plan {
            account: view.view.account,
            rule: rule_id.to_owned(),
            orders: orders.clone(),
        }));
        for o in orders {
            self.submit(
                seq,
                t,
                view.view.account,
                o.instrument,
                o.side,
                o.qty,
                o.limit,
                core,
                out,
            )?;
        }
        Ok(true)
    }

    /// Sends `qty` as privileged IOC orders of [`Owner::Liquidation`]: no
    /// rate limit, no pre-trade check, no latency (ADR 0014 section 3). One
    /// order, or several when `qty` is over the instrument's `max_qty`,
    /// which binds these orders as any other (QA P72, P73): at most
    /// [`MAX_CLOSE_ORDERS`], and the next pass goes on with the rest.
    #[expect(
        clippy::too_many_arguments,
        reason = "one order's fields and the step's state"
    )]
    fn submit(
        &mut self,
        seq: Seq,
        t: SimTime,
        account: AccountId,
        instrument: InstrumentId,
        side: Side,
        qty: Lots,
        limit: Ticks,
        core: &mut u32,
        out: &mut Vec<VenueOutput>,
    ) -> Result<(), String> {
        let most = self
            .exchange
            .ledger()
            .instrument_spec(instrument)
            .ok_or("a liquidation order on an unknown instrument")?
            .spec()
            .max_qty;
        let mut left = qty.0;
        for _ in 0..MAX_CLOSE_ORDERS {
            let part = left.min(most.0);
            if part == 0 {
                break;
            }
            left = left.checked_sub(part).ok_or("liquidation size underflow")?;
            self.submit_one(
                seq,
                t,
                account,
                instrument,
                side,
                Lots(part),
                limit,
                core,
                out,
            )?;
        }
        Ok(())
    }

    /// One order of [`Self::submit`].
    #[expect(
        clippy::too_many_arguments,
        reason = "one order's fields and the step's state"
    )]
    fn submit_one(
        &mut self,
        seq: Seq,
        t: SimTime,
        account: AccountId,
        instrument: InstrumentId,
        side: Side,
        qty: Lots,
        limit: Ticks,
        core: &mut u32,
        out: &mut Vec<VenueOutput>,
    ) -> Result<(), String> {
        self.liquidation_orders = self
            .liquidation_orders
            .checked_add(1)
            .ok_or("liquidation order ids exhausted")?;
        let order = NewOrder {
            flags: crate::orders::OrderFlags::NONE,
            owner: Owner::Liquidation,
            account,
            cl_ord_id: ClOrdId(self.liquidation_orders),
            instrument,
            side,
            qty,
            kind: OrderKind::Limit {
                price: limit,
                tif: Tif::Ioc,
            },
        };
        let index = self.refs.index();
        let marks = &self.marks;
        let prices = move |id| FillPrices {
            index,
            mark: marks.get(&id).copied(),
        };
        let input = CoreInput::Order(OrderCommand::New(order));
        let outputs = self
            .exchange
            .apply_admitted_from(seq, t, &input, *core, prices);
        *core = count(*core, outputs.len())?;
        fatal_free(&outputs)?;
        out.extend(outputs.into_iter().map(VenueOutput::Core));
        Ok(())
    }
}

/// What a pass did before its residual.
enum Pass {
    /// It ended.
    Ended(Outcome),
    /// Its residual is to come.
    Left {
        /// False when margin-rs gave no plan (`PlanUnavailable`).
        planned: bool,
    },
}

/// The most orders one pass sends to close one position, or to sell the XYZ of
/// an account (QA P73): ten times an instrument's `max_qty`.
const MAX_CLOSE_ORDERS: u32 = 10;

/// The cushion over maintenance of `target`, a share of it.
const fn buffer_of(target: Target) -> Decimal {
    match target {
        Target::MaintenanceBuffer => MAINTENANCE_BUFFER,
        Target::Maintenance | Target::Initial | Target::Flat => Decimal::ZERO,
    }
}

/// The collateral at which a pass has done its work before the plan: `mm`,
/// with the target's cushion, rounded up to a quantum.
fn target_mm(view: &CollateralView, params: LiquidationParams) -> Result<i128, String> {
    const OVERFLOW: &str = "liquidation target overflow";
    let extra = Decimal::try_from_i128_with_scale(view.mm, 0)
        .ok()
        .and_then(|mm| mm.checked_mul(buffer_of(params.target)))
        .and_then(|b| i128::try_from(b.ceil()).ok())
        .ok_or(OVERFLOW)?;
    view.mm
        .checked_add(extra)
        .ok_or_else(|| OVERFLOW.to_owned())
}

/// The plan, `None` when margin-rs needed more exact evaluations than its
/// search budget: not a broken invariant, so nothing is sent and the
/// account stays in liquidation, due again at the next view
/// (`PlanUnavailable`). Any other margin-rs error is `Fatal`.
fn available<T>(result: Result<T, margin_rs::MarginError>) -> Result<Option<T>, String> {
    match result {
        Ok(plan) => Ok(Some(plan)),
        Err(margin_rs::MarginError::CloseoutSearchLimit { .. }) => Ok(None),
        Err(e) => Err(format!("margin-rs: {e}")),
    }
}

/// The lot of `instrument`.
fn lot_of(ledger: &crate::ledger::Ledger, instrument: InstrumentId) -> Result<Decimal, String> {
    Ok(ledger
        .instrument_spec(instrument)
        .ok_or("a position on an unknown instrument")?
        .spec()
        .lot)
}

/// What the plan was offered for one position.
#[derive(Debug, Clone, Copy)]
struct Offer {
    instrument: InstrumentId,
    tick: Decimal,
    lot: Decimal,
    /// Signed contracts held.
    held: Decimal,
    /// The slippage cap from the mark.
    cap: Decimal,
    /// True if liquidity was offered: the instrument is Active and has
    /// levels within the cap.
    offered: bool,
}

/// The checks of ADR 0014 section 4 step 4 on one reduce intent; any
/// failure is `Fatal`: the instrument was offered, the side closes, the
/// size is positive and at most the position, the limit is within the cap,
/// and size and limit are on the lot and tick grids.
fn check_intent(
    offer: &Offer,
    side: margin_rs::Action,
    contracts: Decimal,
    limit_price: Decimal,
) -> Result<PlanOrder, String> {
    if !offer.offered {
        return Err("a plan order on an instrument not offered".to_owned());
    }
    let side = match side {
        margin_rs::Action::Buy => Side::Buy,
        margin_rs::Action::Sell => Side::Sell,
        _ => return Err("a plan order with no side".to_owned()),
    };
    let closes = (side == Side::Sell) == (offer.held > Decimal::ZERO);
    if !closes || contracts <= Decimal::ZERO || contracts > offer.held.abs() {
        return Err("a plan order that is not reduce-only".to_owned());
    }
    let within = match side {
        Side::Sell => limit_price >= offer.cap,
        Side::Buy => limit_price <= offer.cap,
    };
    if !within {
        return Err("a plan limit beyond the slippage cap".to_owned());
    }
    let qty = exact_units(contracts, offer.lot, "plan quantity")?;
    let limit = exact_units(limit_price, offer.tick, "plan limit")?;
    Ok(PlanOrder {
        instrument: offer.instrument,
        side,
        qty: Lots(u64::try_from(qty).map_err(|e| e.to_string())?),
        limit: Ticks(limit),
    })
}

/// `core + n`, the execution index after `n` more core outputs.
fn count(core: u32, n: usize) -> Result<u32, String> {
    u32::try_from(n)
        .ok()
        .and_then(|n| core.checked_add(n))
        .ok_or_else(|| "liquidation output index overflow".to_owned())
}

/// A core output of a liquidation order that ends the run is an error of
/// the step: a refused privileged order is a broken invariant.
fn fatal_free(outputs: &[CoreOutput]) -> Result<(), String> {
    match outputs.iter().find(|o| o.is_fatal()) {
        Some(o) => Err(format!("a liquidation order failed: {o:?}")),
        None => Ok(()),
    }
}

/// The cancel outputs of a session close must not end the run: the
/// orders are live by construction.
fn session_fatal_free(outputs: &[CoreOutput]) -> Result<(), String> {
    match outputs.iter().find(|o| o.is_fatal()) {
        Some(o) => Err(format!("a session close cancel failed: {o:?}")),
        None => Ok(()),
    }
}

/// `value / unit` rounded up, as ticks.
fn ticks_up(value: Decimal, unit: Decimal) -> Result<Ticks, String> {
    let n = value
        .checked_div(unit)
        .ok_or_else(|| "a liquidation limit outside the tick range".to_owned())?
        .ceil();
    n.to_string()
        .parse::<u128>()
        .map(Ticks)
        .map_err(|_| "a liquidation limit outside the tick range".to_owned())
}

/// `value / unit` when it is a whole number.
fn exact_units(value: Decimal, unit: Decimal, what: &str) -> Result<u128, String> {
    let n = value
        .checked_div(unit)
        .ok_or_else(|| format!("{what} out of range"))?;
    if n.fract() != Decimal::ZERO || n < Decimal::ZERO {
        return Err(format!("{what} off the grid"));
    }
    n.to_string()
        .parse::<u128>()
        .map_err(|_| format!("{what} out of range"))
}

/// True if `t` is a refresh instant (ECON 3.9): `a + tod + k * r` for an
/// integer `k`, strictly after `t_0`, with refresh not `off`.
fn is_refresh_instant(params: &GridListing, t0: SimTime, t: SimTime) -> bool {
    let Some(r) = params.strikes.refresh_interval else {
        return false;
    };
    let cal = &params.calendar;
    let base = cal
        .anchor_instant
        .0
        .saturating_add(cal.expiry_time_of_day.0);
    r.0 > 0 && t > t0 && t.0 >= base && (t.0 - base).is_multiple_of(r.0)
}

#[cfg(test)]
mod liquidation_tests {
    use super::*;
    use margin_rs::Action;

    /// A short of 10 contracts, mark 100, cap 105, tick 0.01, lot 1.
    fn short() -> Offer {
        Offer {
            instrument: InstrumentId(1),
            tick: Decimal::new(1, 2),
            lot: Decimal::ONE,
            held: Decimal::from(-10),
            cap: Decimal::from(105),
            offered: true,
        }
    }

    #[test]
    fn a_valid_intent_becomes_an_order() {
        let o = check_intent(
            &short(),
            Action::Buy,
            Decimal::from(4),
            Decimal::new(10_450, 2),
        );
        assert_eq!(
            o,
            Ok(PlanOrder {
                instrument: InstrumentId(1),
                side: Side::Buy,
                qty: Lots(4),
                limit: Ticks(10_450),
            })
        );
    }

    /// ADR 0014 section 4 step 4: every failed check is an error, which
    /// the step turns into `Fatal`.
    #[test]
    fn an_invalid_plan_is_fatal() {
        let px = Decimal::from(104);
        let not_offered = Offer {
            offered: false,
            ..short()
        };
        for (offer, side, qty, limit) in [
            (not_offered, Action::Buy, Decimal::ONE, px),
            // Opens instead of closing.
            (short(), Action::Sell, Decimal::ONE, px),
            // Larger than the position: it would flip.
            (short(), Action::Buy, Decimal::from(11), px),
            (short(), Action::Buy, Decimal::ZERO, px),
            // Beyond the cap.
            (short(), Action::Buy, Decimal::ONE, Decimal::new(10_501, 2)),
            // Off the lot and tick grids.
            (short(), Action::Buy, Decimal::new(15, 1), px),
            (short(), Action::Buy, Decimal::ONE, Decimal::new(100_005, 3)),
            (short(), Action::Other, Decimal::ONE, px),
        ] {
            assert!(
                check_intent(&offer, side, qty, limit).is_err(),
                "{side:?} {qty} {limit}"
            );
        }
    }
}

#[cfg(test)]
mod plan_guard_tests {
    use super::available;

    #[test]
    fn a_search_limit_is_unavailable_not_fatal() {
        let limit = margin_rs::MarginError::CloseoutSearchLimit {
            instrument: margin_rs::InstrumentId::new("0000000003").unwrap(),
            level: 0,
            limit: 4096,
        };
        assert_eq!(available::<()>(Err(limit)), Ok(None));
        let other = margin_rs::MarginError::arithmetic("x");
        assert!(available::<()>(Err(other)).is_err());
        assert_eq!(available(Ok(7)), Ok(Some(7)));
    }
}

/// What a trigger that may only reduce watches: an account's position in an
/// instrument, or its leg (ADR 0028).
type WatchedPosition = (AccountId, InstrumentId, Option<PositionSide>);

/// The venue as the trigger cascade sees it (XM8-15a).
struct Host<'a> {
    venue: &'a mut Venue,
    seq: Seq,
    t: SimTime,
    /// The execution index of the next core output of the input.
    core: u32,
    out: &'a mut Vec<VenueOutput>,
    /// The marks this input emitted.
    marks: BTreeMap<InstrumentId, Decimal>,
    /// The index this input emitted.
    index: Option<Decimal>,
}

impl TriggerHost for Host<'_> {
    fn position(
        &self,
        account: AccountId,
        instrument: InstrumentId,
        leg: Option<PositionSide>,
    ) -> i64 {
        self.venue
            .exchange
            .ledger()
            .closable_q(account, instrument, leg)
    }

    fn tick(&self, instrument: InstrumentId) -> Option<Decimal> {
        self.venue
            .exchange
            .ledger()
            .instrument_spec(instrument)
            .map(|s| s.spec().tick)
    }

    fn active(&self, instrument: InstrumentId) -> bool {
        self.venue
            .exchange
            .exchange()
            .router()
            .slot(instrument)
            .is_some_and(|s| s.status == crate::router::InstrumentStatus::Active)
    }

    fn session_open(&self, owner: Owner, account: AccountId) -> bool {
        match owner {
            Owner::Session(session) => self.venue.sessions.open_account(session) == Some(account),
            Owner::Agent(_) | Owner::Liquidation => true,
        }
    }

    fn value(&self, source: TriggerSource, instrument: InstrumentId) -> Option<Decimal> {
        match source {
            TriggerSource::Mark => self.marks.get(&instrument).copied(),
            TriggerSource::Index => self.index,
            TriggerSource::Last => None,
        }
    }

    fn emit(&mut self, event: TriggerEvent) {
        self.out.push(VenueOutput::Trigger(event));
    }

    fn execute(&mut self, order: NewOrder) -> Result<Vec<(InstrumentId, Ticks)>, String> {
        let index = self.venue.refs.index();
        let marks = &self.venue.marks;
        let prices = move |id| FillPrices {
            index,
            mark: marks.get(&id).copied(),
        };
        // The child takes the client id its trigger reserved.
        self.venue
            .exchange
            .exchange_mut()
            .release_cl_ord_id(order.owner, order.cl_ord_id);
        let input = CoreInput::Order(OrderCommand::New(order));
        let closes_leg = order.flags.leg.is_some() && order.flags.only_reduces(order.side);
        let exchange = &mut self.venue.exchange;
        exchange.exchange_mut().set_closing_child(closes_leg);
        let outputs = exchange.apply_admitted_from(self.seq, self.t, &input, self.core, prices);
        exchange.exchange_mut().set_closing_child(false);
        self.core = count(self.core, outputs.len())?;
        let fatal = outputs
            .iter()
            .find(|o| o.is_fatal())
            .map(|o| format!("{o:?}"));
        let trades = outputs
            .iter()
            .filter_map(|o| match o {
                CoreOutput::Trade(trade) => Some((trade.instrument, trade.price)),
                _ => None,
            })
            .collect();
        self.out.extend(outputs.into_iter().map(VenueOutput::Core));
        // A child output that ends the run stops the cascade, as a
        // liquidation order's does.
        match fatal {
            Some(o) => Err(format!("a trigger child failed: {o}")),
            None => {
                // A child that rests keeps its place over the older closes
                // of its leg: a stop is not lost to a take profit.
                let table = self.venue.exchange.exchange().table();
                let resting = table
                    .reduce_only()
                    .iter()
                    .next_back()
                    .copied()
                    .filter(|_| closes_leg)
                    .filter(|id| {
                        table.get(*id).is_some_and(|e| {
                            (e.owner, e.cl_ord_id) == (order.owner, order.cl_ord_id)
                        })
                    });
                let cancelled = self.venue.trim_legs(self.seq, resting, self.out)?;
                self.core = count(self.core, cancelled)?;
                Ok(trades)
            }
        }
    }
}
