//! The JSON wire of WS order entry and account views (`docs/design/gateway.md`
//! 13.6.3, 13.6.4, 13.8.4): the same fields as SBE, rendered from the S7
//! store record alone. The golden vectors in
//! `frontend/test/vectors/ws-orders.json` decode and encode to the same
//! values as the TypeScript client (`tests/order_vectors.rs`).

use std::fmt;

use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::wire::{Digits, Digits128, Published};

/// A signed integer (positions in lots, cash in quanta) as a string of
/// decimal digits with an optional minus sign.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Signed(pub i128);

impl Serialize for Signed {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(&self.0)
    }
}

struct SignedVisitor;

impl Visitor<'_> for SignedVisitor {
    type Value = i128;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a signed string of decimal digits")
    }
    fn visit_str<E: de::Error>(self, v: &str) -> Result<i128, E> {
        let body = v.strip_prefix('-').unwrap_or(v);
        if body.is_empty() || !body.bytes().all(|b| b.is_ascii_digit()) {
            return Err(E::custom(format!("not a signed digit string: {v}")));
        }
        v.parse()
            .map_err(|_| E::custom(format!("out of range: {v}")))
    }
}

impl<'de> Deserialize<'de> for Signed {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_str(SignedVisitor).map(Self)
    }
}

/// A position in lots (`i64`) as a signed digit string.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct SignedLots(pub i64);

impl Serialize for SignedLots {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for SignedLots {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let n = d.deserialize_str(SignedVisitor)?;
        i64::try_from(n).map(Self).map_err(de::Error::custom)
    }
}

/// An open order in the account view: the row of the WS `accountSnapshot`
/// and `openOrder` messages and of REST `GET /api/v1/orders`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(
    description = "An open order: the row of the WebSocket `accountSnapshot` and `openOrder` messages."
)]
pub struct OpenOrder {
    /// The venue's order id.
    pub order_id: Digits,
    /// Its client id in its session.
    pub cl_ord_id: Digits,
    /// The owner session; 0 for the venue (a liquidation order).
    pub session: u32,
    /// The instrument id.
    pub instrument: u32,
    /// `buy` or `sell`.
    #[schema(value_type = crate::openapi::OrderSide)]
    pub side: String,
    /// The leg it trades, `long` or `short`: only an order of an account
    /// in hedge mode has one (ADR 0028).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false, value_type = Option<crate::openapi::PositionSide>)]
    pub position_side: Option<String>,
    /// The lots it shows in the book at a time: only an iceberg order has
    /// one (ADR 0031). Nobody else is told it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub display_qty: Option<Digits>,
    /// The limit price, ticks.
    pub price: Digits128,
    /// Open lots.
    pub leaves: Digits,
    /// Lots filled so far.
    pub cum_qty: Digits,
    /// `new` or `partiallyFilled`.
    #[schema(value_type = crate::openapi::OpenStatus)]
    pub status: String,
}

/// An open trigger (XM8-15b): in the account snapshot, in a
/// `triggerAccepted` report and in an `openTrigger` update. `ordType`
/// `market` has `price` 0 and `tif` empty; `oco` 0 is no group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(
    description = "An open trigger order: the row of the WebSocket `triggerAccepted` and `openTrigger` messages."
)]
pub struct TriggerRow {
    /// The venue's trigger id.
    pub trigger_id: Digits,
    /// The client id of the trigger, also of the order it fires.
    pub cl_ord_id: Digits,
    /// The owner session.
    pub session: u32,
    /// The instrument id.
    pub instrument: u32,
    /// `buy` or `sell`.
    #[schema(value_type = crate::openapi::OrderSide)]
    pub side: String,
    /// The leg its child trades, `long` or `short`: only a trigger of an
    /// account in hedge mode has one (ADR 0028).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false, value_type = Option<crate::openapi::PositionSide>)]
    pub position_side: Option<String>,
    /// Quantity, lots.
    pub qty: Digits,
    /// The price watched: `last`, `mark` or `index`.
    #[schema(value_type = crate::openapi::TriggerSource)]
    pub source: String,
    /// `atOrAbove` or `atOrBelow`.
    #[schema(value_type = crate::openapi::TriggerOp)]
    pub op: String,
    /// The trigger level, ticks.
    pub level: Digits128,
    /// The child order's type: `market` or `limit`.
    #[schema(value_type = crate::openapi::ChildType)]
    pub ord_type: String,
    /// The child's limit price, ticks; `"0"` for a market child.
    pub price: Digits128,
    /// The child's time in force; empty for a market child.
    #[schema(value_type = crate::openapi::ChildTif)]
    pub tif: String,
    /// The child may only reduce the position.
    pub reduce_only: bool,
    /// The one cancels other group in the owner session; `"0"` for none.
    pub oco: Digits,
}

/// One point of an account's equity curve (XM8-16).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schema(description = "One point of an account's equity curve.")]
pub struct EquityPoint {
    /// The collateral view's time.
    pub t: Digits,
    /// Its equity, cash quanta.
    pub equity: Signed,
}

/// A position in lots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(
    description = "A position in lots, as of the view's `seq`: the row of the WebSocket `accountSnapshot.positions`."
)]
pub struct Position {
    /// The position's id, `"<instrument>:long"` or `"<instrument>:short"`:
    /// only on the legs of an account in hedge mode (ADR 0028).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub position_id: Option<String>,
    /// The instrument id.
    pub instrument: u32,
    /// The leg, with `positionId`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false, value_type = Option<crate::openapi::PositionSide>)]
    pub position_side: Option<String>,
    /// Signed lots: positive long, negative short.
    pub lots: SignedLots,
}

/// A collateral view, with its own `seq` and `t` (13.8.4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(
    description = "The account's last released collateral view, with its own `seq` and `t`: the WebSocket `collateral` message. Cash amounts are in quanta of `10^-cashDecimals` USDC; `xyz` in quanta of `xyzQuantum` (`GET /api/v1/run`)."
)]
pub struct Collateral {
    /// The input that produced the view.
    pub seq: Digits,
    /// Its simulated time, ns.
    pub t: Digits,
    /// USDC balance, quanta.
    pub cash: Signed,
    /// XYZ balance, base quanta.
    pub xyz: Signed,
    /// Equity at the marks: cash, XYZ at the index and the positions' unrealised PnL, quanta.
    pub equity: Signed,
    /// Collateral: equity less the haircuts, quanta.
    pub collateral: Signed,
    /// Initial margin requirement, quanta.
    pub im: Signed,
    /// Maintenance margin requirement, quanta: below it the account is liquidated.
    pub mm: Signed,
    /// Each net position with a margin, its `im` and `mm` under the M2 rule,
    /// priced by the hub from the view's own input (XM8-16); live updates
    /// and the snapshot's view alike. Absent when none is listed, and
    /// always under the scenario rule.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub margins: Vec<PositionMargin>,
    /// Each open position's economics at the view's own input (ADR 0024):
    /// the ledger's counters, entry price and unrealised PnL at the mark,
    /// with an option's Greeks only for a view subscribed with `greeks`
    /// (and REST `GET /api/v1/positions?includeGreeks=true`); a row per open leg for an account in hedge mode (ADR 0028). Absent
    /// when the account holds nothing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub positions: Vec<PositionView>,
    /// What the account's positions closed in this run realised, paid in
    /// fees and received in funding (QA N55).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub closed: Option<ClosedTotals>,
    /// The portfolio's Greeks per underlying over `positions`, as `greeks`
    /// of `GET /api/v1/positions?includeGreeks=true` with no filter: only
    /// for a view subscribed with `greeks` (ADR 0024 section 4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub greeks: Option<Vec<UnderlyingGreeks>>,
}

/// The counters of the positions closed in the run (QA N55).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(
    description = "The ledger's counters summed over the account's positions closed in this run (by a fill, an auto-deleveraging close or an expiry), in cash quanta. A position carried from the previous run counts from its carried basis. With the rows of `positions` they are the account's totals of the run."
)]
pub struct ClosedTotals {
    /// Realised PnL, before fees and funding.
    pub realised: Signed,
    /// Fees; negative for net rebates.
    pub fees: Signed,
    /// Funding received; negative if paid.
    pub funding: Signed,
}

/// The totals of a collateral view (ADR 0024): `GET /api/v1/account`'s,
/// with no per position rows (those are `GET /api/v1/positions`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(
    description = "The account's balances, collateral and margin totals from its last released collateral view, with that view's own `seq` and `t`. Cash amounts (`cash`, `equity`, `collateral`, `im`, `mm`) are signed digit strings in cash quanta of `10^-cashDecimals` USDC (micro USDC by default); `xyz` in quanta of `xyzQuantum` (`GET /api/v1/run`). Below `mm` the account is liquidated."
)]
pub struct CollateralTotals {
    /// The input that produced the view: it moves with the marks. The
    /// `seq` of the WebSocket `collateral` message for this view and of
    /// `GET /api/v1/positions` when it reads the same view.
    pub seq: Digits,
    /// Its simulated time, ns.
    pub t: Digits,
    /// USDC balance, quanta.
    pub cash: Signed,
    /// XYZ balance, base quanta.
    pub xyz: Signed,
    /// Equity at the marks: cash, XYZ at the index and the positions' unrealised PnL, quanta.
    pub equity: Signed,
    /// Collateral: equity less the haircuts, quanta.
    pub collateral: Signed,
    /// Initial margin requirement, quanta.
    pub im: Signed,
    /// Maintenance margin requirement, quanta: below it the account is liquidated.
    pub mm: Signed,
    /// What the account's positions closed in this run realised, paid in
    /// fees and received in funding. With the `realised`, `fees` and
    /// `funding` of every row of `GET /api/v1/positions` at the same
    /// `seq`, the account's totals of the run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub closed: Option<ClosedTotals>,
}

impl From<&Collateral> for CollateralTotals {
    fn from(c: &Collateral) -> Self {
        Self {
            seq: c.seq,
            t: c.t,
            cash: c.cash,
            xyz: c.xyz,
            equity: c.equity,
            collateral: c.collateral,
            im: c.im,
            mm: c.mm,
            closed: c.closed,
        }
    }
}

/// One open position's economics (ADR 0024): a row of a collateral view
/// and of `GET /api/v1/positions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(
    description = "One open position at the collateral view's `seq`: the ledger's counters, its average entry price, its unrealised PnL at the instrument's last mark, its margin under the M2 rule and, when asked for, an option's Greeks. Units: `lots` in lots; `basis`, `upnl`, `realised`, `fees`, `funding`, `im` and `mm` signed digit strings in cash quanta (`10^-cashDecimals` USDC, `GET /api/v1/run`; micro USDC by default); `entryPrice` and `mark` decimal strings in USDC per unit of the underlying (not ticks, unlike a fill's `price`)."
)]
pub struct PositionView {
    /// The position's id: opaque and stable for the run. The instrument id
    /// in decimal for a net position; `"<instrument>:long"` or
    /// `"<instrument>:short"` for a leg of an account in hedge mode (ADR
    /// 0028).
    pub position_id: String,
    /// The instrument id.
    pub instrument: u32,
    /// The leg, `long` or `short`: only on a derivative of an account in
    /// hedge mode, which has one row per open leg.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false, value_type = Option<crate::openapi::PositionSide>)]
    pub position_side: Option<String>,
    /// Signed lots of the instrument: positive long, negative short. Times
    /// `lot * contractSize` it is units of the underlying.
    pub lots: SignedLots,
    /// Signed cash value of the open position at its entry prices, cash
    /// quanta: positive long, negative short.
    pub basis: Signed,
    /// Average entry price, `basis / (lots * lot * contractSize)` in USDC per
    /// unit of the underlying (the premium per unit for an option), rounded
    /// half to even to 12 places. A computed value, not a tick.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub entry_price: Option<Published>,
    /// The instrument's last mark, as published: a decimal in USDC per
    /// unit of the underlying (the premium per unit for an option), not
    /// ticks; absent before the first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub mark: Option<Published>,
    /// Unrealised PnL at `mark`, cash quanta: `round_half_even(lots * lot *
    /// contractSize * mark / c_q) - basis`; absent with no mark.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub upnl: Option<Signed>,
    /// Cumulative realised PnL of the instrument's position, cash quanta.
    pub realised: Signed,
    /// Cumulative fees, cash quanta; negative for net rebates.
    pub fees: Signed,
    /// Cumulative funding received, cash quanta; negative if paid.
    pub funding: Signed,
    /// Its initial margin under the M2 rule, cash quanta (REST only; the
    /// WebSocket view lists it in `margins`). On every REST row under the
    /// M2 rules: `"0"` for a position with no margin (spot, a long option).
    /// Absent under the scenario rule (`xynthex-scenario-pm/1`, one
    /// margin for the whole account) and on the WebSocket rows. Margin is
    /// the net position's: of the two legs of an account in hedge mode the
    /// one on the side of the net carries it whole and the other `"0"`
    /// (both `"0"` when they are equal), so the rows never count it twice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub im: Option<Signed>,
    /// Its maintenance margin, cash quanta, present as `im`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub mm: Option<Signed>,
    /// An option's Greeks, only with `includeGreeks=true` (REST) or
    /// `greeks` in the account subscribe (WebSocket); absent
    /// for any other kind (a spot, future or perpetual position's delta is
    /// its size, `lots * lot * contractSize`, counted in the answer's
    /// totals) and for an option with no mark.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub greeks: Option<PositionGreeks>,
}

/// One set of Greeks (ADR 0024).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schema(
    description = "Black-76 Greeks, rounded half to even to 12 places: `delta` in units of the underlying, `gamma` in units of the underlying per USDC of the forward, `vega` in USDC per volatility point (0.01), `theta` in USDC per day (1/365 year)."
)]
pub struct Greeks {
    /// `dV/dF`.
    pub delta: Published,
    /// `d2V/dF2`.
    pub gamma: Published,
    /// `dV/dsigma` per volatility point.
    pub vega: Published,
    /// Time decay per day.
    pub theta: Published,
}

/// An option position's Greeks (ADR 0024).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schema(
    description = "An option position's Greeks: the undiscounted Black-76 at the forward published with the option's last mark, its strike, the time from that mark to its expiry (years of 365 days), and the volatility that prices the mark. With no such volatility they are the intrinsic limit and `iv` is absent."
)]
pub struct PositionGreeks {
    /// The forward used: the `OptionForward` of the expiry at the mark.
    pub forward: Published,
    /// The implied volatility used, a fraction (0.8 is 80 percent); absent
    /// for the intrinsic limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub iv: Option<Published>,
    /// Per unit of the underlying.
    pub unit: Greeks,
    /// The position's: `unit` times `lots * lot * contractSize`.
    pub position: Greeks,
}

/// The Greeks of one underlying, summed over the account's selected
/// positions on it (ADR 0024; QA 35 N4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schema(
    description = "The portfolio's Greeks on one underlying, over every position the filters select (all pages): the option positions' Greeks (`position`) plus each spot, future and perpetual position's delta, its size `lots * lot * contractSize` in units of the underlying (its gamma, vega and theta are 0). Units as `Greeks`. An option with no mark is not in it; the account's `xyz` balance is not a position and is not in it either."
)]
pub struct UnderlyingGreeks {
    /// The underlying, `XYZ`.
    pub underlying: String,
    /// Summed `delta`, units of the underlying: the options' and the
    /// linear positions'.
    pub delta: Published,
    /// Summed `gamma` (the options' alone).
    pub gamma: Published,
    /// Summed `vega`, USDC per volatility point (the options' alone).
    pub vega: Published,
    /// Summed `theta`, USDC per day (the options' alone).
    pub theta: Published,
}

/// One position's margin in a collateral view (XM8-16).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schema(description = "One position's margin under the M2 rule.")]
pub struct PositionMargin {
    /// The instrument.
    pub instrument: u32,
    /// Its initial margin, cash quanta.
    pub im: Signed,
    /// Its maintenance margin, cash quanta.
    pub mm: Signed,
}

/// The account's liquidation status in a snapshot: the last
/// `liquidationStatus`, with its `seq` and `t` (13.8.4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(description = "The account's last liquidation record: the WebSocket `liquidationStatus`.")]
pub struct Liquidation {
    /// `started` while the venue works on the account, or `ended`.
    #[schema(value_type = crate::openapi::LiquidationState)]
    pub state: String,
    /// How it ended. While started: `none`, or after a pass that left work
    /// `open` or `planUnavailable`.
    #[schema(value_type = crate::openapi::LiquidationOutcome)]
    pub outcome: String,
    /// The input of the record.
    pub seq: Digits,
    /// Its simulated time, ns.
    pub t: Digits,
}

/// A position closed by its instrument's expiry (XM8-18; gateway.md
/// 13.8.4), or a carried position settled at the run change (ADR 0026):
/// the `settled` update and a row of the snapshot's `settled`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(
    description = "A position closed by its instrument's expiry (one row per open leg for an account in hedge mode, with `positionSide`), or a position carried from the previous run and settled at the run change because its instrument expired between the runs (`atRunStart`): one row for the net position and no `positionSide`, also in hedge mode, and no row when the long and the short are the same size."
)]
pub struct SettledRow {
    /// The input of the expiry; at the run change, the run's first input.
    pub seq: Digits,
    /// Its simulated time, ns.
    pub t: Digits,
    /// The instrument id; `0` for a position settled at the run change
    /// (this run does not list its instrument: `atRunStart` names it).
    pub instrument: u32,
    /// The leg closed, `long` or `short`, for an account in hedge mode
    /// (ADR 0028); absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<crate::openapi::PositionSide>, nullable = false)]
    pub position_side: Option<String>,
    /// The position closed, in lots, signed (its side).
    pub lots: SignedLots,
    /// The settlement price, as published; at the run change, the index
    /// the previous run ended at.
    pub price: Published,
    /// The cash it moved to the account, in quanta (negative when paid).
    /// For a leg, what it settled for on its own: a future's profit or loss
    /// against the leg's entry, an option's exercise cash. The rows of both
    /// legs of a future can add up to more or less than the cash moved: a
    /// fill that opened a leg against the other one already moved the
    /// difference. At the run change it is already in the run's opening balance.
    pub cash: Signed,
    /// Present only for a position carried from the previous run and
    /// settled at the run change (ADR 0026): its instrument's symbol in
    /// that run. Absent for an expiry in this run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false, example = "XYZ-20270107-1000-C")]
    pub at_run_start: Option<String>,
}

/// `GET /api/v1/account` (ADR 0024): balances, collateral and margin
/// totals, liquidation and settlements, at one `seq`; the positions are
/// `GET /api/v1/positions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(
    description = "The account view: its balances, collateral and margin totals, liquidation state and last settlements, and how many positions it holds; what the WebSocket `accountSnapshot` holds at the same `seq`, its orders, triggers, positions and equity curve aside (`GET /api/v1/orders`, `/triggers`, `/positions`, `/equity`). Two `seq`s: the top level `seq` is the account's records' (it moves with each report the account's store records: orders, triggers, fills, ADL closes, liquidation records, settlements; not with the marks) and is the WebSocket `accountSnapshot`'s `seq`; `collateral.seq` is the collateral view's (it moves with the marks), the WebSocket `collateral` message's and the `seq` of `GET /api/v1/positions`. Poll `collateral.seq` to follow equity and margin, the top level `seq` to follow orders and fills."
)]
pub struct AccountAnswer {
    /// The input of the account's last record in its report store (an
    /// order or trigger report, a fill, an ADL close, a liquidation record,
    /// a settlement); `"0"` before any. The WebSocket `accountSnapshot`'s `seq`. It does not move with
    /// the marks: `collateral.seq` does.
    pub seq: Digits,
    /// That input's simulated time, ns.
    pub t: Digits,
    /// The account's position mode, `oneWay` or `hedge` (ADR 0028;
    /// `PUT /api/v1/account/position-mode` sets it).
    #[schema(value_type = crate::openapi::PositionMode)]
    pub position_mode: String,
    /// The number of open positions at `seq` (of open legs in hedge mode).
    /// Not known, and may read `0` or
    /// less than the account holds, while `collateral` is `null` (the first
    /// seconds of a run): read it once `collateral` is there.
    pub position_count: u64,
    /// The last released collateral view's totals; `null` before the first.
    #[schema(required = true)]
    pub collateral: Option<CollateralTotals>,
    /// The last liquidation record; `null` when none.
    #[schema(required = true)]
    pub liquidation: Option<Liquidation>,
    /// The account's last settlements at expiry, oldest first.
    pub settled: Vec<SettledRow>,
    /// The totals of the run before this one, when the account was
    /// carried from it (ADR 0026): what it realised, paid in fees and
    /// received in funding there. Absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub previous_run: Option<PreviousRun>,
}

/// The totals of an account's previous run (ADR 0026 addendum), recorded
/// in the account carry when that run ended: the ledger's counters summed
/// over the account's positions of that run, every one (closed and
/// settled ones too). Its fills are `GET /api/v1/fills?runId=`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PreviousRun {
    /// The run's id.
    pub run_id: String,
    /// Its realised PnL, cash quanta: fills, auto-deleveraging closes and
    /// settlements at expiry.
    pub realised: Signed,
    /// Its fees, cash quanta (negative: net rebates).
    pub fees: Signed,
    /// Its funding, cash quanta (negative: paid).
    pub funding: Signed,
}

/// `GET /api/v1/positions` (ADR 0024): one page of the account's open
/// positions at its last released collateral view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(
    description = "One page of the account's open positions, in instrument order, from its last released collateral view: `seq` and `t` are that view's (`collateral.seq` of `GET /api/v1/account`, the WebSocket `collateral` message's `seq`), so an unchanged `seq` means nothing changed."
)]
pub struct PositionsAnswer {
    /// The collateral view's input; `"0"` before the first view. It moves
    /// with the marks, as `collateral.seq` of `GET /api/v1/account`, not
    /// as that answer's top level `seq`.
    pub seq: Digits,
    /// Its simulated time, ns.
    pub t: Digits,
    /// The page, in instrument order.
    pub positions: Vec<PositionView>,
    /// The cursor of the next page, opaque; `null` on the last page.
    #[schema(required = true)]
    pub next: Option<String>,
    /// The requested ids with no open position (with `positionId` or
    /// `ids` only).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<String>,
    /// With `includeGreeks=true`: the portfolio's Greeks per underlying
    /// (options, and the delta of spot, future and perpetual positions),
    /// summed over every position the filters select, not only this page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub greeks: Option<Vec<UnderlyingGreeks>>,
}

/// `GET /api/v1/positions/{positionId}` (ADR 0024).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(
    description = "One open position at the account's last released collateral view (`seq`, `t`)."
)]
pub struct PositionAnswer {
    /// The collateral view's input, as `seq` of `GET /api/v1/positions`.
    pub seq: Digits,
    /// Its simulated time, ns.
    pub t: Digits,
    /// The position.
    pub position: PositionView,
}

/// A server frame of order entry or the account view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
// No `deny_unknown_fields` on a server frame (as `Server`): a field added
// later (`fill.fee`, XM8-14) must not break a client built before it. The
// vector round trips stay strict: re-encoding must give the frame back.
#[allow(missing_docs, clippy::large_enum_variant)] // a wire record, built and written at once
pub enum OrderServer {
    SessionInfo {
        session: u32,
        account: u32,
        cod: String,
        cash_decimals: u32,
        xyz_quantum: Published,
    },
    OrderAccepted {
        acct_seq: Digits,
        seq: Digits,
        index: u32,
        t: Digits,
        session: u32,
        replayed: bool,
        order_id: Digits,
        cl_ord_id: Digits,
        instrument: u32,
        side: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        position_side: Option<String>,
        cum_qty: Digits,
        cum_cash: Signed,
        leaves: Digits,
        status: String,
        req_ref: Digits,
        req_session: u32,
        limit: Digits128,
        /// The lots an iceberg order shows at a time (ADR 0031): absent on
        /// an order that shows whole.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display_qty: Option<Digits>,
    },
    OrderRejected {
        acct_seq: Digits,
        seq: Digits,
        index: u32,
        t: Digits,
        session: u32,
        replayed: bool,
        order_id: Digits,
        cl_ord_id: Digits,
        instrument: u32,
        side: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        position_side: Option<String>,
        cum_qty: Digits,
        cum_cash: Signed,
        leaves: Digits,
        status: String,
        req_ref: Digits,
        req_session: u32,
        reason: String,
        sub_code: u32,
        text: String,
    },
    Fill {
        acct_seq: Digits,
        seq: Digits,
        index: u32,
        t: Digits,
        session: u32,
        replayed: bool,
        order_id: Digits,
        cl_ord_id: Digits,
        instrument: u32,
        side: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        position_side: Option<String>,
        cum_qty: Digits,
        cum_cash: Signed,
        leaves: Digits,
        status: String,
        trade_id: Digits,
        liquidity: String,
        price: Digits128,
        qty: Digits,
        /// This side's fee in signed cash quanta (ECON 10.4; XM8-14):
        /// negative for a rebate. Absent from a server before it: `None`,
        /// unknown, never read as 0.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fee: Option<Signed>,
    },
    OrderDone {
        acct_seq: Digits,
        seq: Digits,
        index: u32,
        t: Digits,
        session: u32,
        replayed: bool,
        order_id: Digits,
        cl_ord_id: Digits,
        instrument: u32,
        side: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        position_side: Option<String>,
        cum_qty: Digits,
        cum_cash: Signed,
        leaves: Digits,
        status: String,
        terminal: String,
        cancel_reason: Option<String>,
        /// The request this answers, when a cancel asked for it (QA P15):
        /// absent on every other end of an order.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req_ref: Option<Digits>,
        /// The session that asked, with `req_ref`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req_session: Option<u32>,
    },
    OrderReplaced {
        acct_seq: Digits,
        seq: Digits,
        index: u32,
        t: Digits,
        session: u32,
        replayed: bool,
        order_id: Digits,
        cl_ord_id: Digits,
        instrument: u32,
        side: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        position_side: Option<String>,
        cum_qty: Digits,
        cum_cash: Signed,
        leaves: Digits,
        status: String,
        req_ref: Digits,
        req_session: u32,
        price: Digits128,
        qty: Digits,
    },
    ReplaceRejected {
        acct_seq: Digits,
        seq: Digits,
        index: u32,
        t: Digits,
        session: u32,
        replayed: bool,
        order_id: Digits,
        cl_ord_id: Digits,
        instrument: u32,
        side: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        position_side: Option<String>,
        cum_qty: Digits,
        cum_cash: Signed,
        leaves: Digits,
        status: String,
        req_ref: Digits,
        req_session: u32,
        reason: String,
        sub_code: u32,
    },
    /// Issue #22: a mass cancel was applied; `orders` and
    /// `triggersCancelled` count what it cancelled (each with its own
    /// report before this one).
    MassCancelReport {
        acct_seq: Digits,
        seq: Digits,
        index: u32,
        t: Digits,
        session: u32,
        replayed: bool,
        req_ref: Digits,
        req_session: u32,
        instrument: Option<u32>,
        side: Option<String>,
        triggers: bool,
        orders: u32,
        triggers_cancelled: u32,
    },
    /// Issue #22: a mass cancel was rejected; nothing was cancelled.
    MassCancelRejected {
        acct_seq: Digits,
        seq: Digits,
        index: u32,
        t: Digits,
        session: u32,
        replayed: bool,
        req_ref: Digits,
        req_session: u32,
        instrument: Option<u32>,
        side: Option<String>,
        triggers: bool,
        reason: String,
    },
    CancelRejected {
        acct_seq: Digits,
        seq: Digits,
        index: u32,
        t: Digits,
        session: u32,
        replayed: bool,
        order_id: Digits,
        cl_ord_id: Digits,
        instrument: u32,
        side: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        position_side: Option<String>,
        cum_qty: Digits,
        cum_cash: Signed,
        leaves: Digits,
        status: String,
        req_ref: Digits,
        req_session: u32,
        reason: String,
    },
    EdgeReject {
        ref_template: String,
        req_ref: Digits,
        cl_ord_id: Digits,
        order_id: Digits,
        reason: String,
        text: String,
    },
    ReplayGap {
        oldest: Digits,
    },
    ReplayComplete {
        through: Digits,
        latest: Digits,
    },
    SessionClosed {
        acct_seq: Digits,
        seq: Digits,
        index: u32,
        t: Digits,
        session: u32,
        replayed: bool,
        close_reason: String,
        cancelled: u32,
    },
    /// The report's owner `session` is the row's.
    TriggerAccepted {
        acct_seq: Digits,
        seq: Digits,
        index: u32,
        t: Digits,
        replayed: bool,
        req_ref: Digits,
        req_session: u32,
        #[serde(flatten)]
        trigger: TriggerRow,
    },
    TriggerRejected {
        acct_seq: Digits,
        seq: Digits,
        index: u32,
        t: Digits,
        session: u32,
        replayed: bool,
        req_ref: Digits,
        req_session: u32,
        cl_ord_id: Digits,
        reason: String,
    },
    TriggerFired {
        acct_seq: Digits,
        seq: Digits,
        index: u32,
        t: Digits,
        session: u32,
        replayed: bool,
        trigger_id: Digits,
        cl_ord_id: Digits,
        /// The child's quantity: the trigger's, or a reduce-only child's
        /// clipped to the position at fire time.
        qty: Digits,
    },
    TriggerCancelled {
        acct_seq: Digits,
        seq: Digits,
        index: u32,
        t: Digits,
        session: u32,
        replayed: bool,
        req_ref: Digits,
        req_session: u32,
        trigger_id: Digits,
        reason: String,
    },
    TriggerDeferred {
        acct_seq: Digits,
        seq: Digits,
        index: u32,
        t: Digits,
        session: u32,
        replayed: bool,
        trigger_id: Digits,
    },
    AdlClose {
        acct_seq: Digits,
        seq: Digits,
        index: u32,
        t: Digits,
        session: u32,
        replayed: bool,
        instrument: u32,
        side: String,
        /// The leg closed, for a hedged account (ADR 0028).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        position_side: Option<String>,
        lots: Digits,
        /// The net position after the close.
        position: SignedLots,
        cash: Signed,
        at_mark: bool,
    },
    LiquidationStatus {
        acct_seq: Digits,
        seq: Digits,
        index: u32,
        t: Digits,
        session: u32,
        replayed: bool,
        state: String,
        outcome: String,
    },
    /// The account's position mode from now on (ADR 0028): the answer to a
    /// `setPositionMode`, and news to every other connection of the
    /// account, which reads `reqSession` as another's.
    PositionModeChanged {
        acct_seq: Digits,
        seq: Digits,
        index: u32,
        t: Digits,
        session: u32,
        replayed: bool,
        req_ref: Digits,
        req_session: u32,
        mode: String,
    },
    /// A `setPositionMode` was refused; the mode stays as it was.
    PositionModeRejected {
        acct_seq: Digits,
        seq: Digits,
        index: u32,
        t: Digits,
        session: u32,
        replayed: bool,
        req_ref: Digits,
        req_session: u32,
        reason: String,
    },
    AccountSnapshot {
        id: u32,
        seq: Digits,
        t: Digits,
        /// `oneWay` or `hedge` (ADR 0028); absent from a server before it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        position_mode: Option<String>,
        orders: Vec<OpenOrder>,
        /// The open triggers of the account's sessions (XM8-15b); absent
        /// when none (and from a server before it).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        triggers: Vec<TriggerRow>,
        positions: Vec<Position>,
        /// Required, `null` when none.
        #[serde(deserialize_with = "Option::deserialize")]
        collateral: Option<Collateral>,
        /// Required, `null` when none: a missing field is a decode error.
        #[serde(deserialize_with = "Option::deserialize")]
        liquidation: Option<Liquidation>,
        /// The account's equity since the run started, oldest first, one
        /// point per simulated second (XM8-16); absent when none.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        equity_history: Vec<EquityPoint>,
        /// The account's last settlements, oldest first (XM8-18); absent
        /// when none.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        settled: Vec<SettledRow>,
    },
    OpenOrder {
        seq: Digits,
        t: Digits,
        order_id: Digits,
        cl_ord_id: Digits,
        session: u32,
        instrument: u32,
        side: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        position_side: Option<String>,
        /// The lots an iceberg order shows at a time (ADR 0031).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display_qty: Option<Digits>,
        price: Digits128,
        leaves: Digits,
        cum_qty: Digits,
        status: String,
    },
    /// A trigger row after a change: `status` `open`, `fired` or
    /// `cancelled` (XM8-15b); a fired or cancelled one leaves the view.
    OpenTrigger {
        seq: Digits,
        t: Digits,
        status: String,
        #[serde(flatten)]
        trigger: TriggerRow,
    },
    /// A net position after a change; for an account in hedge mode a leg,
    /// with its `positionId` and `positionSide` (ADR 0028).
    Position {
        seq: Digits,
        t: Digits,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        position_id: Option<String>,
        instrument: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        position_side: Option<String>,
        lots: SignedLots,
    },
    /// A position closed by its instrument's expiry (XM8-18): one per
    /// position, before the `position` update that clears it.
    Settled {
        #[serde(flatten)]
        row: SettledRow,
    },
    Collateral {
        seq: Digits,
        t: Digits,
        cash: Signed,
        xyz: Signed,
        equity: Signed,
        collateral: Signed,
        im: Signed,
        mm: Signed,
        /// Per position (XM8-16); absent when none.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        margins: Vec<PositionMargin>,
        /// Per open position's economics (ADR 0024); absent when none.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        positions: Vec<PositionView>,
        /// The counters of the positions closed in the run (QA N55).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        closed: Option<ClosedTotals>,
        /// The portfolio's Greeks per underlying, only for a view
        /// subscribed with `greeks` (ADR 0024 section 4).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        greeks: Option<Vec<UnderlyingGreeks>>,
    },
}

impl OrderServer {
    /// The frame's JSON text.
    ///
    /// # Panics
    ///
    /// Never: every field serializes.
    #[must_use]
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("an order frame serializes")
    }
}

/// A client frame of order entry or the account view (13.6.3, 13.8.4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[allow(missing_docs)]
pub enum OrderClient {
    /// `takeover` (gateway.md 5.2 step 2a): over the account's limit,
    /// close the account's other session and open this one; false when
    /// absent and left out when false.
    OpenSession {
        id: u32,
        cod: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        takeover: bool,
    },
    CloseSession {},
    /// `postOnly` (issue #20) and `reduceOnly` (issue #21): optional,
    /// false when absent and left out when false, so a client before them
    /// sends the same frame.
    NewOrder {
        req_id: Digits,
        cl_ord_id: Digits,
        instrument: u32,
        side: String,
        qty: Digits,
        ord_type: String,
        price: Digits128,
        tif: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        post_only: bool,
        /// `reduceOnly` (issue #21): as `postOnly`.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        reduce_only: bool,
        /// `long` or `short`: the leg the order trades, required on a
        /// derivative in hedge mode and refused otherwise (ADR 0028).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        position_side: Option<String>,
        /// The lots the order shows in the book at a time (an iceberg
        /// order, ADR 0031): absent for an order that shows whole.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display_qty: Option<Digits>,
    },
    CancelOrder {
        req_id: Digits,
        by: String,
        order_id: Digits,
        cl_ord_id: Digits,
    },
    ReplaceOrder {
        req_id: Digits,
        by: String,
        order_id: Digits,
        cl_ord_id: Digits,
        price: Digits128,
        qty: Digits,
    },
    ReportReplayRequest {
        req_id: Digits,
        from: Digits,
    },
    /// XM8-15b: `ordType` `market` (price 0) or `limit` (price and
    /// `tif`); `source` `last`, `mark` or `index`; `op` `atOrAbove` or
    /// `atOrBelow`; `oco` 0 for no group.
    PlaceTrigger {
        req_id: Digits,
        cl_ord_id: Digits,
        instrument: u32,
        side: String,
        qty: Digits,
        source: String,
        op: String,
        level: Digits128,
        ord_type: String,
        price: Digits128,
        tif: String,
        reduce_only: bool,
        oco: Digits,
        /// The leg its child trades, as a `newOrder`'s.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        position_side: Option<String>,
    },
    /// XM8-15b: by the trigger's client id.
    CancelTrigger {
        req_id: Digits,
        cl_ord_id: Digits,
    },
    /// Issue #22: cancels the session's own orders (and, with `triggers`,
    /// its open triggers) on `instrument` and `side`, each `null` or
    /// absent for all. Answered by `massCancelReport` or
    /// `massCancelRejected` after the cancels' own reports.
    MassCancel {
        req_id: Digits,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        instrument: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        side: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        triggers: bool,
    },
    /// ADR 0028: sets the account's position mode, `oneWay` or `hedge`.
    /// Answered by `positionModeChanged` or `positionModeRejected`.
    SetPositionMode {
        req_id: Digits,
        mode: String,
    },
    /// `greeks`: the view's `collateral`, live and in the snapshot, also
    /// carries each option row's Greeks and the portfolio's (ADR 0024
    /// section 4); false when absent and left out when false.
    Subscribe {
        id: u32,
        scope: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        greeks: bool,
    },
}

/// Known enumerated names (13.8.4); others are kept as unknown.
pub mod names {
    /// `side` of an order.
    pub const SIDES: [&str; 2] = ["buy", "sell"];
    /// `positionSide`: a leg in hedge mode (ADR 0028).
    pub const POSITION_SIDES: [&str; 2] = ["long", "short"];
    /// `positionMode`, and `mode` of the position mode messages.
    pub const POSITION_MODES: [&str; 2] = ["oneWay", "hedge"];
    /// `reason` of a `positionModeRejected`.
    pub const POSITION_MODE_REJECT_REASONS: [&str; 4] =
        ["UnknownAccount", "OpenPosition", "LiveOrder", "OpenTrigger"];
    /// `status`.
    pub const STATUSES: [&str; 6] = [
        "new",
        "partiallyFilled",
        "filled",
        "cancelled",
        "rejected",
        "replaced",
    ];
    /// `terminal`.
    pub const TERMINALS: [&str; 2] = ["filled", "cancelled"];
    /// `liquidity`.
    pub const LIQUIDITY: [&str; 2] = ["maker", "taker"];
    /// `cod`.
    pub const CODS: [&str; 3] = ["accountDefault", "on", "off"];
    /// `state`.
    pub const STATES: [&str; 2] = ["started", "ended"];
    /// `outcome`.
    pub const OUTCOMES: [&str; 7] = [
        "none",
        "recovered",
        "open",
        "uncovered",
        "planUnavailable",
        "closedCovered",
        "closedByAdl",
    ];
    /// `closeReason`.
    /// `closeReason`: the core's reasons, then the edge's `takenOver`
    /// (gateway.md 5.2 step 2a).
    pub const CLOSE_REASONS: [&str; 6] = [
        "logout",
        "disconnect",
        "heartbeatTimeout",
        "slowConsumer",
        "operator",
        "takenOver",
    ];
    /// `source` of a trigger.
    pub const TRIGGER_SOURCES: [&str; 3] = ["last", "mark", "index"];
    /// `op` of a trigger.
    pub const TRIGGER_OPS: [&str; 2] = ["atOrAbove", "atOrBelow"];
    /// `status` of an `openTrigger` update.
    pub const TRIGGER_STATUSES: [&str; 3] = ["open", "fired", "cancelled"];
    /// `reason` of a `triggerCancelled`.
    pub const TRIGGER_CANCEL_REASONS: [&str; 6] = [
        "requested",
        "liquidation",
        "reduceOnly",
        "oco",
        "expired",
        "sessionClosed",
    ];
    /// `reason` of a `triggerRejected`.
    pub const TRIGGER_REJECT_REASONS: [&str; 9] = [
        "unknownAccount",
        "unknownInstrument",
        "invalid",
        "duplicateClOrdId",
        "unknownTrigger",
        "notOwner",
        "session",
        "quantityOutOfRange",
        "positionSide",
    ];
    /// `cancelReason`.
    pub const CANCEL_REASONS: [&str; 13] = [
        "requested",
        "iocRemainder",
        "engineAbort",
        "residualRefused",
        "selfTradePrevention",
        "massCancel",
        "liquidation",
        "autoDeleverage",
        "replaceRejected",
        "sessionClose",
        "reduceOnly",
        "expired",
        "priceBand",
    ];
}
