//! The reward and the termination flag (ADR 0016 sections 3 and 6): pure
//! functions over the outputs, so the environment computes them from the
//! outputs of its run and a test recomputes them from a replay of the tape.
//!
//! `Eq_a(b)` is the ECON 10.3 equity of the agent's account in the last
//! collateral view published at or before `b`: every input at `b` is
//! dispatched before the class 4 events of `b` (CORE 2.1), and the view
//! values the ledger at the published index and marks. With decisions on
//! whole seconds, there is one at every decision instant.
//!
//! The options environment's reward (XM6-10d) reads the trading equity
//! instead ([`trading_equity_at`]): `Eq_a(b)` less the value of the
//! account's endowment at the published mark of its lane, the definition
//! of the `account.trading_net` score up to the last view, so the
//! endowment's revaluation is not rewarded.

use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;
use xynthex_core::ledger::collateral::{AccountState, CollateralView};
use xynthex_core::orders::{Owner, Side};
use xynthex_core::outputs::CoreOutput;
use xynthex_core::venue::VenueOutput;
use xynthex_types::{AccountId, AgentId, InstrumentId, SimTime};

/// The scale of a cash quantum: 10^-6 USDC (`CashQuantum::MICRO`).
const CASH_SCALE: u32 = 6;

/// An output with its input's sequence and instant.
pub type TimedOutput = (u64, SimTime, VenueOutput);

/// The index of the first output after `b`: outputs are in tape order, so
/// their instants never decrease.
fn end_of(outputs: &[TimedOutput], b: SimTime) -> usize {
    outputs.partition_point(|(_, t, _)| *t <= b)
}

/// The last collateral view of `account` at or before `b`: a binary search
/// to `b`, then a backward scan to the view (one per second per account).
#[must_use]
pub fn view_at(outputs: &[TimedOutput], account: AccountId, b: SimTime) -> Option<CollateralView> {
    outputs[..end_of(outputs, b)]
        .iter()
        .rev()
        .find_map(|(_, _, o)| match o {
            VenueOutput::Collateral(v) if v.account == account => Some(*v),
            _ => None,
        })
}

/// The endowment's lane: the spot instrument, the only one whose base an
/// account holds ([`xynthex_scenarios::rm2::SPOT_ID`], instrument 0 of
/// R-M2 and R-FULL), whose mark [`xynthex_scenarios::lockstep::reward_output`]
/// keeps.
pub const ENDOWMENT_LANE: InstrumentId = xynthex_scenarios::rm2::SPOT_ID;

/// The collateral view of `account` at or before `b` with its index in
/// `outputs`, and its endowment `q_0`: the XYZ of its first view.
fn own_view(
    outputs: &[TimedOutput],
    account: AccountId,
    b: SimTime,
) -> Option<(usize, CollateralView, i128)> {
    let own = |o: &VenueOutput| match o {
        VenueOutput::Collateral(v) if v.account == account => Some(*v),
        _ => None,
    };
    let (at, view) = outputs[..end_of(outputs, b)]
        .iter()
        .enumerate()
        .rev()
        .find_map(|(i, (_, _, o))| own(o).map(|v| (i, v)))?;
    let q0 = outputs[..=at].iter().find_map(|(_, _, o)| own(o))?.xyz;
    Some((at, view, q0))
}

/// The trading equity of `account` at `b` in USDC, exact (XM6-10d): the
/// ECON 10.3 equity of its last collateral view at or before `b` less the
/// value of its endowment `q_0` (the XYZ of its first view) at the mark of
/// [`ENDOWMENT_LANE`] published before that view, valued as the ledger
/// values XYZ: `q_0 * base_quantum * mark`, half to even to the cash
/// quantum, with the run's `base_quantum` (`rm2::constants().margin`).
///
/// That mark is the index the view values XYZ at, so with no fill on the
/// lane the endowment's revaluation cancels exactly and this is the
/// definition of `account.trading_net`. The identity needs two conditions
/// of the run, which R-M2 and R-FULL meet: mark decimals not below index
/// decimals (both 6), and a spot mark at every collateral step (both on
/// the 1 s grid, the marks published before the views of the same step).
/// A view whose XYZ is not `q_0` (a fill or a forced sale on the lane) is
/// valued all the same; [`endowment_traded`] flags it.
///
/// # Errors
///
/// [`RewardError::NoEquity`] with no view, [`RewardError::NoMark`] with no
/// mark before it, [`RewardError::Overflow`].
pub fn trading_equity_at(
    outputs: &[TimedOutput],
    account: AccountId,
    b: SimTime,
) -> Result<Decimal, RewardError> {
    let (at, view, q0) = own_view(outputs, account, b).ok_or(RewardError::NoEquity(b))?;
    let mark = outputs[..at]
        .iter()
        .rev()
        .find_map(|(_, _, o)| match o {
            VenueOutput::Mark(m) if m.instrument == ENDOWMENT_LANE => Some(m.value),
            _ => None,
        })
        .ok_or(RewardError::NoMark(b))?;
    let overflow = |_| RewardError::Overflow;
    let held = Decimal::try_from_i128_with_scale(q0, 0)
        .map_err(overflow)?
        .checked_mul(xynthex_scenarios::rm2::constants().margin.base_quantum)
        .and_then(|q| q.checked_mul(mark))
        .ok_or(RewardError::Overflow)?
        .round_dp_with_strategy(CASH_SCALE, RoundingStrategy::MidpointNearestEven);
    Decimal::try_from_i128_with_scale(view.equity, CASH_SCALE)
        .map_err(overflow)?
        .checked_sub(held)
        .ok_or(RewardError::Overflow)
}

/// True if the XYZ of `account`'s view at or before `b` is not its
/// endowment `q_0`: a fill or a forced sale on [`ENDOWMENT_LANE`], where
/// `account.trading_net` is undefined. The options environment ends the
/// episode `Terminated` there (XM6-10d; ADR 0016 section 3).
#[must_use]
pub fn endowment_traded(outputs: &[TimedOutput], account: AccountId, b: SimTime) -> bool {
    own_view(outputs, account, b).is_some_and(|(_, v, q0)| v.xyz != q0)
}

/// `Eq_a(b)` in USDC, exact.
#[must_use]
pub fn equity_at(outputs: &[TimedOutput], account: AccountId, b: SimTime) -> Option<Decimal> {
    view_at(outputs, account, b).map(|v| Decimal::from_i128_with_scale(v.equity, CASH_SCALE))
}

/// True if the account is in `Default` (ECON 11.1) as of `b`: the
/// termination of ADR 0016 section 3.
#[must_use]
pub fn in_default(outputs: &[TimedOutput], account: AccountId, b: SimTime) -> bool {
    view_at(outputs, account, b).is_some_and(|v| v.state == AccountState::Default)
}

/// The taped rejections of `agent`'s commands with an instant in
/// `(from, to]`, `RateLimited` included.
#[must_use]
pub fn rejections(outputs: &[TimedOutput], agent: AgentId, from: SimTime, to: SimTime) -> u64 {
    let owner = Owner::Agent(agent);
    let n = outputs[end_of(outputs, from)..end_of(outputs, to)]
        .iter()
        .filter(|(_, _, o)| match o {
            VenueOutput::Core(
                CoreOutput::Rejected { owner: w, .. }
                | CoreOutput::ReplaceRejected { owner: w, .. }
                | CoreOutput::CancelRejected { owner: w, .. },
            ) => *w == owner,
            _ => false,
        })
        .count();
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// The taped refusals of `agent`'s actions (ADR 0016 section 15) decided
/// at an instant in `[from, to)`: an action decided at `b_j` is charged in
/// the step that starts at `b_j`.
#[must_use]
pub fn refusals(list: &[(AgentId, SimTime)], agent: AgentId, from: SimTime, to: SimTime) -> u64 {
    let n = list
        .iter()
        .filter(|(a, t)| *a == agent && from <= *t && *t < to)
        .count();
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// One step's reward, exact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StepReward {
    /// `Eq_a(b_j)`; the execution result for the execution environment.
    pub before: Decimal,
    /// `Eq_a(b_(j+1))`, or the execution result.
    pub after: Decimal,
    /// Taped rejections in the window: the venue's, plus the refused
    /// actions of [`StepReward::refusals`].
    pub rejections: u64,
    /// Of `rejections`, the taped refused actions (ADR 0016 section 15).
    pub refusals: u64,
    /// `after - before - penalty * rejections`.
    pub reward: Decimal,
}

/// Why a reward cannot be computed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RewardError {
    /// No collateral view of the account at a decision instant.
    #[error("no equity of the account at {0:?}")]
    NoEquity(SimTime),
    /// No published mark of the endowment's lane before the view at an
    /// instant (the trading equity).
    #[error("no mark of the endowment lane at {0:?}")]
    NoMark(SimTime),
    /// A `Decimal` overflow.
    #[error("the reward overflows")]
    Overflow,
}

/// `r = Eq_a(b_(j+1)) - Eq_a(b_j) - penalty * rejections` (ADR 0016
/// sections 6 and 15): `rejections` counts the venue's rejections in
/// `(from, to]` and the refused actions of `refused` in `[from, to)`.
///
/// # Errors
///
/// [`RewardError`].
pub fn step_reward(
    outputs: &[TimedOutput],
    account: AccountId,
    agent: AgentId,
    from: SimTime,
    to: SimTime,
    penalty: Decimal,
    refused: &[(AgentId, SimTime)],
) -> Result<StepReward, RewardError> {
    let before = equity_at(outputs, account, from).ok_or(RewardError::NoEquity(from))?;
    let after = equity_at(outputs, account, to).ok_or(RewardError::NoEquity(to))?;
    charged(outputs, agent, from, to, penalty, refused, before, after)
}

/// [`step_reward`] on the trading equity ([`trading_equity_at`]): the
/// options environment's reward (XM6-10d). Its sum over an episode is the
/// change of the trading equity between the views read at `b_0` and at
/// `b_N`, less the penalties: the change of `account.trading_net` up to the
/// last view at or before `b_N`. What trades after that view and before
/// the stop is in the score and in no reward.
///
/// # Errors
///
/// [`RewardError`].
pub fn trading_step_reward(
    outputs: &[TimedOutput],
    account: AccountId,
    agent: AgentId,
    from: SimTime,
    to: SimTime,
    penalty: Decimal,
    refused: &[(AgentId, SimTime)],
) -> Result<StepReward, RewardError> {
    let before = trading_equity_at(outputs, account, from)?;
    let after = trading_equity_at(outputs, account, to)?;
    charged(outputs, agent, from, to, penalty, refused, before, after)
}

/// What an execution reward is measured against (ADR 0030): the parent
/// order, its window and the price of what it leaves unexecuted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionTerms {
    /// The instrument traded.
    pub instrument: InstrumentId,
    /// The parent order's side.
    pub side: Side,
    /// The parent order's lots.
    pub lots: u64,
    /// The arrival: the first decision, `b_0`.
    pub start: SimTime,
    /// The end of the window: the last decision, `b_(max_steps)`.
    pub end: SimTime,
    /// The price of one tick, in USDC per unit of XYZ.
    pub tick: Decimal,
    /// Units of XYZ per lot.
    pub lot_base: Decimal,
    /// The charge on each lot left unexecuted at the end, in basis points
    /// of the arrival price.
    pub unexecuted_bps: u64,
}

/// The parent order's fills of `account` at or before `b`: on its
/// instrument and side, from its arrival.
fn parent_fills<'a>(
    outputs: &'a [TimedOutput],
    account: AccountId,
    terms: &'a ExecutionTerms,
    b: SimTime,
) -> impl Iterator<Item = &'a xynthex_core::outputs::Fill> {
    outputs[..end_of(outputs, b)]
        .iter()
        .filter_map(move |(_, t, o)| match o {
            VenueOutput::Core(CoreOutput::Fill(f))
                if *t >= terms.start
                    && f.account == account
                    && f.instrument == terms.instrument
                    && f.side == terms.side =>
            {
                Some(f)
            }
            _ => None,
        })
}

/// The lots of the parent order `account` executed at or before `b`.
#[must_use]
pub fn executed_lots(
    outputs: &[TimedOutput],
    account: AccountId,
    terms: &ExecutionTerms,
    b: SimTime,
) -> u64 {
    parent_fills(outputs, account, terms, b).fold(0, |n, f| n.saturating_add(f.qty.0))
}

/// The arrival price of the parent order: its instrument's last mark
/// published at or before the arrival.
///
/// # Errors
///
/// [`RewardError::NoMark`].
pub fn arrival_price(
    outputs: &[TimedOutput],
    terms: &ExecutionTerms,
) -> Result<Decimal, RewardError> {
    outputs[..end_of(outputs, terms.start)]
        .iter()
        .rev()
        .find_map(|(_, _, o)| match o {
            VenueOutput::Mark(m) if m.instrument == terms.instrument => Some(m.value),
            _ => None,
        })
        .ok_or(RewardError::NoMark(terms.start))
}

/// The execution result of the parent order at `b` in USDC, exact (ADR
/// 0030): over its fills up to `b`, the distance from the arrival price in
/// the order's favour times the quantity, less their fees; once the window
/// is over (`b` at its end, or the account in `Default`), less the charge on
/// the lots left unexecuted. It is minus the implementation shortfall.
///
/// # Errors
///
/// [`RewardError::NoMark`] with no arrival price, [`RewardError::Overflow`].
pub fn execution_result(
    outputs: &[TimedOutput],
    account: AccountId,
    terms: &ExecutionTerms,
    b: SimTime,
) -> Result<Decimal, RewardError> {
    let arrival = arrival_price(outputs, terms)?;
    let overflow = RewardError::Overflow;
    let mut result = Decimal::ZERO;
    let mut executed = 0_u64;
    for f in parent_fills(outputs, account, terms, b) {
        let price = u64::try_from(f.price.0)
            .ok()
            .and_then(|p| Decimal::from(p).checked_mul(terms.tick))
            .ok_or(overflow)?;
        let edge = match terms.side {
            Side::Buy => arrival.checked_sub(price),
            Side::Sell => price.checked_sub(arrival),
        };
        let fee = Decimal::try_from_i128_with_scale(f.fee, CASH_SCALE).map_err(|_| overflow)?;
        result = edge
            .and_then(|e| e.checked_mul(Decimal::from(f.qty.0)))
            .and_then(|e| e.checked_mul(terms.lot_base))
            .and_then(|e| e.checked_sub(fee))
            .and_then(|e| e.checked_add(result))
            .ok_or(overflow)?;
        executed = executed.saturating_add(f.qty.0);
    }
    if b < terms.end && !in_default(outputs, account, b) {
        return Ok(result);
    }
    arrival
        .checked_mul(terms.lot_base)
        .and_then(|v| v.checked_mul(Decimal::from(terms.lots.saturating_sub(executed))))
        .and_then(|v| v.checked_mul(Decimal::from(terms.unexecuted_bps)))
        .and_then(|v| v.checked_div(Decimal::from(10_000)))
        .and_then(|charge| result.checked_sub(charge))
        .ok_or(overflow)
}

/// The execution environment's reward over `(from, to]` (ADR 0030): the
/// change of [`execution_result`], less the rejection penalty of
/// [`step_reward`]. Its sum over an episode is the result of the parent
/// order at the end, less the penalties.
///
/// # Errors
///
/// As [`execution_result`].
#[allow(clippy::too_many_arguments)]
pub fn execution_step_reward(
    outputs: &[TimedOutput],
    account: AccountId,
    agent: AgentId,
    terms: &ExecutionTerms,
    from: SimTime,
    to: SimTime,
    penalty: Decimal,
    refused: &[(AgentId, SimTime)],
) -> Result<StepReward, RewardError> {
    let before = execution_result(outputs, account, terms, from)?;
    let after = execution_result(outputs, account, terms, to)?;
    charged(outputs, agent, from, to, penalty, refused, before, after)
}

/// The reward of a step from `before` to `after`, charged its penalty.
#[allow(clippy::too_many_arguments)]
fn charged(
    outputs: &[TimedOutput],
    agent: AgentId,
    from: SimTime,
    to: SimTime,
    penalty: Decimal,
    refused: &[(AgentId, SimTime)],
    before: Decimal,
    after: Decimal,
) -> Result<StepReward, RewardError> {
    let refusals = refusals(refused, agent, from, to);
    let rejections = rejections(outputs, agent, from, to).saturating_add(refusals);
    let charge = penalty
        .checked_mul(Decimal::from(rejections))
        .ok_or(RewardError::Overflow)?;
    let reward = after
        .checked_sub(before)
        .and_then(|d| d.checked_sub(charge))
        .ok_or(RewardError::Overflow)?;
    Ok(StepReward {
        before,
        after,
        rejections,
        refusals,
        reward,
    })
}
