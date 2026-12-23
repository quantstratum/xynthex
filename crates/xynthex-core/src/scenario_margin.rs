//! The X-M3 margin rule (ADR 0014 section 6, D4; XM3-13): the scenario
//! portfolio rule, and the `margin.rule` choice between it and the M2
//! per-position rule.
//!
//! | Xynthex rule id | Computed by |
//! |---|---|
//! | `xynthex-m2/1` | the ledger's per-position rule of ECON 11.2 (ADR 0009), the D4 fallback and the default of [`MarginRule`]; kept to replay the runs recorded under it |
//! | `xynthex-m2/2` | the same rule with per-side IM extremes and per-order mark-loss bounds (no credit for a favourable limit) |
//! | `xynthex-m2/3` | `xynthex-m2/2`, and a stressed account's risk-increasing resting orders cancelled at each collateral view |
//! | `xynthex-m2/4` | `xynthex-m2/3`, and a risk-reducing order priced through the mark admitted only while the account can pay its loss; the `serve` default |
//! | `xynthex-scenario-pm/1` | margin-rs `scenario-pm/2` (`ScenarioPm::scenario_pm_v2`), over the scenario values of this module |
//!
//! The Xynthex id `xynthex-scenario-pm/1` maps to margin-rs `scenario-pm/2`
//! (margin-rs 0.3.1). margin-rs `scenario-pm/1` does not match ADR 0014: it
//! credits a long option only by its value change and charges the linear
//! floor on the gross notional; version 2 counts a long option at its full
//! scenario value and charges `G = rate * (gross - |net|)`, with the
//! admission bound of the ADR.
//!
//! **The split (ADR 0014 section 6).** The core computes the scenario
//! values, because an option is repriced by the `libm` kernel of ECON 6.8
//! ([`crate::reference::ReferenceEngine::scenario_values`]); margin-rs
//! receives exact decimals only and does the netting, the maximum, the
//! floors and the one rounding up to the cash quantum (ECON 2.2 rule 7);
//! admission and the views take the same exact figures from
//! [`crate::scenario_exact`] where its domain holds (XM4-00). A
//! linear instrument has no scenario mark: its value in scenario `(x, v)` is
//! the exact `m * (1 + x)`, so margin-rs's loss `-Qc * M * (m_s - m)` is
//! the exact `-Qc * M * m * x`.
//!
//! Scenarios are indexed by price move ascending, then volatility move
//! ascending, as the grids are declared (validated strictly ascending): `s
//! = i * |vol moves| + j`. A tie on the worst scenario takes the lowest
//! index (margin-rs).

use std::collections::BTreeMap;

use margin_rs::MarginError;
pub use margin_rs::rules::{PmBreakdown, ScenarioPmRequirement};
use margin_rs::rules::{PmLeg, PmLegKind, PmOrder, ScenarioPm, ScenarioPmRates, ScenarioSets};
use xynthex_types::{AccountId, Decimal, InstrumentId, InstrumentKind};

use crate::ledger::Ledger;
use crate::ledger::Side;
use crate::ledger::collateral::{AccountState, CollateralView, MarginParams, OrderRisk, Prices};
use crate::margin_view::{account_id, instrument_id};
use crate::scenario_exact::{DenseScenarios, Set, SetTerms, set_terms};

/// The Xynthex id of the M2 per-position rule (ECON 11.2): the D4 fallback.
pub const M2_RULE_ID: &str = "xynthex-m2/1";
/// The Xynthex id of the corrected M2 per-position rule (ECON 11.2):
/// independent buy/sell IM extremes and per-order mark-loss bounds.
pub const M2_V2_RULE_ID: &str = "xynthex-m2/2";
/// The Xynthex id of `xynthex-m2/2` with the stressed-account cancel
/// (QA N25): the admission of `xynthex-m2/2`, and at each collateral view
/// (sub-step 2.8) every account that is not `Healthy` loses its resting
/// orders that are not risk-reducing, so none of them fills once the
/// account can no longer afford it.
pub const M2_V3_RULE_ID: &str = "xynthex-m2/3";
/// The Xynthex id of `xynthex-m2/3` with the loss test (QA N32): a
/// risk-reducing order that loses against the mark is admitted only if the
/// account can pay that loss with the losses of its resting orders, and
/// each collateral view cancels the resting orders whose loss no longer
/// fits. Otherwise an account could hand another more than it has at an
/// arbitrary price, and the insurance fund would pay the difference.
pub const M2_V4_RULE_ID: &str = "xynthex-m2/4";
/// The Xynthex id of the scenario portfolio rule (ADR 0014 section 6).
pub const SCENARIO_PM_RULE_ID: &str = "xynthex-scenario-pm/1";
/// The margin-rs rule `xynthex-scenario-pm/1` is computed by.
pub const SCENARIO_PM_MARGIN_RS_RULE: &str = "scenario-pm/2";

/// `pm.*` (ADR 0014 section 6): the grids and the floor rates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PmParams {
    /// `pm.im_price_moves`: the price moves `x` of the `im` scenarios.
    pub im_price_moves: Vec<Decimal>,
    /// `pm.mm_price_moves`: the price moves `x` of the `mm` scenarios.
    pub mm_price_moves: Vec<Decimal>,
    /// `pm.vol_moves`: the volatility moves `v`, shared by both sets.
    pub vol_moves: Vec<Decimal>,
    /// `pm.short_option_floor_im`, the rate of `F` in `im`. Default 0.01.
    pub short_option_floor_im: Decimal,
    /// `pm.short_option_floor_mm`, the rate of `F` in `mm`. Default 0.005.
    pub short_option_floor_mm: Decimal,
    /// `pm.linear_spread_floor_im`, the rate of `G` in `im`. Default 0.01.
    pub linear_spread_floor_im: Decimal,
    /// `pm.linear_spread_floor_mm`, the rate of `G` in `mm`. Default 0.005.
    pub linear_spread_floor_mm: Decimal,
}

impl Default for PmParams {
    fn default() -> Self {
        let d = Decimal::new;
        Self {
            im_price_moves: vec![d(-10, 2), d(-5, 2), d(0, 0), d(5, 2), d(10, 2)],
            mm_price_moves: vec![d(-5, 2), d(-25, 3), d(0, 0), d(25, 3), d(5, 2)],
            vol_moves: vec![d(-25, 2), d(0, 0), d(25, 2)],
            short_option_floor_im: d(1, 2),
            short_option_floor_mm: d(5, 3),
            linear_spread_floor_im: d(1, 2),
            linear_spread_floor_mm: d(5, 3),
        }
    }
}

impl PmParams {
    /// The domains: each grid non-empty and strictly ascending, price moves
    /// in `(-1, 1)` (a linear scenario price stays positive), volatility
    /// moves in `[-1, 1]` (a scenario `sigma` stays non-negative), rates in
    /// `[0, 1]`; the `mm` price moves inside the `im` range and each `mm`
    /// rate at most its `im` one (which bounds, but does not exclude, an
    /// `mm` above `im`: see ADR 0014 section 6).
    ///
    /// # Errors
    ///
    /// The name of the first field out of its domain.
    pub fn validate(&self) -> Result<(), &'static str> {
        let ascending = |v: &[Decimal]| !v.is_empty() && v.windows(2).all(|w| w[0] < w[1]);
        let price = |v: &[Decimal]| v.iter().all(|x| *x > -Decimal::ONE && *x < Decimal::ONE);
        if !ascending(&self.im_price_moves) || !price(&self.im_price_moves) {
            return Err("pm.im_price_moves");
        }
        if !ascending(&self.mm_price_moves) || !price(&self.mm_price_moves) {
            return Err("pm.mm_price_moves");
        }
        if !ascending(&self.vol_moves)
            || !self
                .vol_moves
                .iter()
                .all(|v| *v >= -Decimal::ONE && *v <= Decimal::ONE)
        {
            return Err("pm.vol_moves");
        }
        // The `mm` price moves lie inside the `im` range and each `mm`
        // floor rate is at most its `im` one (XM3-13b review). This does
        // not make `mm <= im` a theorem: an `mm` point that is not an `im`
        // point (the default +-0.025) can be the worst for a short
        // butterfly centred on it. ADR 0014 accepts that for v1.
        let (lo, hi) = (
            self.im_price_moves.first().copied().unwrap_or_default(),
            self.im_price_moves.last().copied().unwrap_or_default(),
        );
        if self.mm_price_moves.iter().any(|x| *x < lo || *x > hi) {
            return Err("pm.mm_price_moves");
        }
        if self.short_option_floor_mm > self.short_option_floor_im {
            return Err("pm.short_option_floor_mm");
        }
        if self.linear_spread_floor_mm > self.linear_spread_floor_im {
            return Err("pm.linear_spread_floor_mm");
        }
        let rate = |r: Decimal| r >= Decimal::ZERO && r <= Decimal::ONE;
        for (r, name) in [
            (self.short_option_floor_im, "pm.short_option_floor_im"),
            (self.short_option_floor_mm, "pm.short_option_floor_mm"),
            (self.linear_spread_floor_im, "pm.linear_spread_floor_im"),
            (self.linear_spread_floor_mm, "pm.linear_spread_floor_mm"),
        ] {
            if !rate(r) {
                return Err(name);
            }
        }
        Ok(())
    }

    fn grid(&self, price: &[Decimal]) -> Vec<(Decimal, Decimal)> {
        price
            .iter()
            .flat_map(|x| self.vol_moves.iter().map(move |v| (*x, *v)))
            .collect()
    }

    /// The `im` scenarios `(x, v)`, in index order.
    #[must_use]
    pub fn im_grid(&self) -> Vec<(Decimal, Decimal)> {
        self.grid(&self.im_price_moves)
    }

    /// The `mm` scenarios `(x, v)`, in index order.
    #[must_use]
    pub fn mm_grid(&self) -> Vec<(Decimal, Decimal)> {
        self.grid(&self.mm_price_moves)
    }

    /// Every distinct `(x, v)` of both grids, ascending: the points an
    /// option is repriced at, once each.
    #[must_use]
    pub fn points(&self) -> Vec<(Decimal, Decimal)> {
        let mut all: Vec<(Decimal, Decimal)> = self.im_grid();
        all.extend(self.mm_grid());
        all.sort();
        all.dedup();
        all
    }
}

/// `margin.rule` (ADR 0014 section 6; D4).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum MarginRule {
    /// `xynthex-m2/1`: the ECON 11.2 per-position rule. The default, and
    /// the meaning of every manifest before config schema 5.
    #[default]
    M2,
    /// `xynthex-m2/2`: the ECON 11.2 per-position rule with independent
    /// buy/sell IM extremes and per-order mark-loss bounds.
    M2V2,
    /// `xynthex-m2/3`: the admission of [`MarginRule::M2V2`], and the
    /// risk-increasing resting orders of an account that is not `Healthy`
    /// cancelled at each collateral view (QA N25).
    M2V3,
    /// `xynthex-m2/4`: [`MarginRule::M2V3`], and the loss against the mark
    /// of a risk-reducing order tested at admission and, resting, at each
    /// collateral view (QA N32).
    M2V4,
    /// `xynthex-scenario-pm/1` with its `pm.*` parameters.
    ScenarioPm(PmParams),
}

impl MarginRule {
    /// The Xynthex rule id, `name/version`.
    #[must_use]
    pub const fn id(&self) -> &'static str {
        match self {
            Self::M2 => M2_RULE_ID,
            Self::M2V2 => M2_V2_RULE_ID,
            Self::M2V3 => M2_V3_RULE_ID,
            Self::M2V4 => M2_V4_RULE_ID,
            Self::ScenarioPm(_) => SCENARIO_PM_RULE_ID,
        }
    }

    /// True when the rule uses the `xynthex-m2/2` admission bounds
    /// (`xynthex-m2/2`, `xynthex-m2/3` and `xynthex-m2/4`).
    #[must_use]
    pub const fn is_m2_v2(&self) -> bool {
        matches!(self, Self::M2V2 | Self::M2V3 | Self::M2V4)
    }

    /// True when a collateral view that is not `Healthy` cancels the
    /// account's risk-increasing resting orders (`xynthex-m2/3` and `/4`).
    #[must_use]
    pub const fn cancels_when_stressed(&self) -> bool {
        matches!(self, Self::M2V3 | Self::M2V4)
    }

    /// True when a risk-reducing order must be able to pay its loss against
    /// the mark (QA N32): `xynthex-m2/4` and the scenario rule.
    #[must_use]
    pub const fn tests_reducing_loss(&self) -> bool {
        matches!(self, Self::M2V4 | Self::ScenarioPm(_))
    }

    /// True when a collateral view cancels the resting orders whose loss
    /// against the mark the account can no longer pay (`xynthex-m2/4`).
    #[must_use]
    pub const fn cancels_unpayable_losses(&self) -> bool {
        matches!(self, Self::M2V4)
    }

    /// The version of the M2 per-position rule (`xynthex-m2/<version>`),
    /// `None` under the scenario rule.
    #[must_use]
    pub const fn m2_version(&self) -> Option<u32> {
        match self {
            Self::M2 => Some(1),
            Self::M2V2 => Some(2),
            Self::M2V3 => Some(3),
            Self::M2V4 => Some(4),
            Self::ScenarioPm(_) => None,
        }
    }

    /// The scenario parameters, under the scenario rule.
    #[must_use]
    pub const fn pm(&self) -> Option<&PmParams> {
        match self {
            Self::M2 | Self::M2V2 | Self::M2V3 | Self::M2V4 => None,
            Self::ScenarioPm(p) => Some(p),
        }
    }
}

/// One option's scenario values: by `(x, v)` of [`PmParams::points`].
pub type OptionScenarios = BTreeMap<(Decimal, Decimal), Decimal>;

/// The scenario values of every marked option, by instrument: computed at
/// each option mark (sub-steps 2.3 and 2.7) under the scenario rule, empty
/// under M2.
pub type ScenarioMarks = BTreeMap<InstrumentId, OptionScenarios>;

/// Why a scenario figure could not be computed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PmError {
    /// A position or an order on an instrument without a published mark.
    #[error("instrument {0} has no published mark")]
    MissingMark(InstrumentId),
    /// An option without scenario values for a grid point.
    #[error("option {0} has no scenario value")]
    MissingScenario(InstrumentId),
    /// The ledger refused (an unknown instrument or account), with the
    /// ledger's own text, so a failed view reads as under the M2 rule.
    #[error("{0}")]
    Ledger(String),
    /// margin-rs refused or overflowed.
    #[error("margin-rs: {0}")]
    Margin(#[from] MarginError),
    /// A figure that is not a whole number of cash quanta in range.
    #[error("figure out of range")]
    Range,
}

/// The `im` and `mm` figures in cash quanta, with margin-rs's result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PmFigures {
    /// `im`, rounded up once to `c_q`.
    pub im: i128,
    /// `mm`, rounded up once to `c_q`.
    pub mm: i128,
    /// The margin-rs requirement and breakdowns.
    pub requirement: ScenarioPmRequirement,
}

/// One instrument the rule values: its core id, kind, lot, contract size
/// and mark.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Line {
    pub(crate) id: InstrumentId,
    pub(crate) kind: InstrumentKind,
    pub(crate) mark: Decimal,
}

/// The spec fields the rule reads.
#[derive(Debug, Clone, Copy)]
struct Spec {
    kind: InstrumentKind,
    lot: Decimal,
    contract_size: Decimal,
    tick: Decimal,
}

fn scale_of(ledger: &Ledger) -> u32 {
    ledger.cash_quantum().dp()
}

/// A figure as cash quanta: margin-rs rounds it up to `scale` decimals.
fn quanta(figure: Decimal, scale: u32) -> Result<i128, PmError> {
    let mut f = figure;
    f.rescale(scale);
    if f.scale() != scale {
        return Err(PmError::Range);
    }
    Ok(f.mantissa())
}

/// The margin-rs rule over `lines`, with the scenario values of `marks`
/// (ADR 0014 section 6), rounding to `scale` decimals.
fn rule(
    pm: &PmParams,
    lines: &[Line],
    marks: &ScenarioMarks,
    scale: u32,
) -> Result<ScenarioPm, PmError> {
    let set = |grid: Vec<(Decimal, Decimal)>| -> Result<_, PmError> {
        grid.into_iter()
            .map(|(x, v)| {
                let mut values = BTreeMap::new();
                for l in lines {
                    let value = match l.kind {
                        InstrumentKind::Option { .. } => *marks
                            .get(&l.id)
                            .and_then(|s| s.get(&(x, v)))
                            .ok_or(PmError::MissingScenario(l.id))?,
                        _ => Decimal::ONE
                            .checked_add(x)
                            .and_then(|f| l.mark.checked_mul(f))
                            .ok_or(PmError::Range)?,
                    };
                    values.insert(instrument_id(l.id)?, value);
                }
                Ok(values)
            })
            .collect::<Result<Vec<_>, PmError>>()
    };
    let scenarios = ScenarioSets {
        initial: set(pm.im_grid())?,
        maintenance: set(pm.mm_grid())?,
    };
    let usdc = margin_rs::Asset::new("USDC")?;
    Ok(ScenarioPm::scenario_pm_v2(
        usdc,
        scale,
        ScenarioPmRates {
            short_option_floor_rate: pm.short_option_floor_im,
            linear_floor_rate: pm.linear_spread_floor_im,
        },
        ScenarioPmRates {
            short_option_floor_rate: pm.short_option_floor_mm,
            linear_floor_rate: pm.linear_spread_floor_mm,
        },
        scenarios,
    )?)
}

/// The instruments, legs and orders the rule values, with the index in
/// the lines (and legs) of each order's instrument.
pub(crate) type Legs = (Vec<Line>, Vec<PmLeg>, Vec<PmOrder>, Vec<usize>);

/// The legs and orders of `positions` and `orders` (spot left out: XYZ
/// carries no margin, D6), every ordered instrument with a leg, zero
/// contracts if none is held.
pub(crate) fn legs(
    ledger: &Ledger,
    positions: &BTreeMap<InstrumentId, i64>,
    orders: &[OrderRisk],
    prices: &impl Prices,
) -> Result<Legs, PmError> {
    let mut held: BTreeMap<InstrumentId, i64> = BTreeMap::new();
    for (id, q) in positions {
        held.insert(*id, *q);
    }
    for o in orders {
        held.entry(o.instrument).or_insert(0);
    }
    let spec = |id: InstrumentId| {
        ledger
            .instrument_spec(id)
            .map(|s| {
                let s = s.spec();
                Spec {
                    kind: s.kind,
                    lot: s.lot,
                    contract_size: s.contract_size,
                    tick: s.tick,
                }
            })
            .ok_or_else(|| PmError::Ledger(format!("unknown instrument {id}")))
    };
    let (mut lines, mut pm_legs) = (Vec::new(), Vec::new());
    let mut line_of: BTreeMap<InstrumentId, usize> = BTreeMap::new();
    for (id, q) in held {
        let s = spec(id)?;
        if s.kind == InstrumentKind::Spot {
            continue;
        }
        line_of.insert(id, lines.len());
        let mark = prices.mark(id).ok_or(PmError::MissingMark(id))?;
        let kind = match s.kind {
            InstrumentKind::Option { .. } => PmLegKind::Option {
                underlying_price: prices.index(),
            },
            _ => PmLegKind::Linear,
        };
        lines.push(Line {
            id,
            kind: s.kind,
            mark,
        });
        pm_legs.push(PmLeg {
            instrument: instrument_id(id)?,
            kind,
            contracts: Decimal::from(q).checked_mul(s.lot).ok_or(PmError::Range)?,
            multiplier: s.contract_size,
            mark,
        });
    }
    let mut pm_orders = Vec::new();
    let mut order_line = Vec::new();
    for o in orders {
        let s = spec(o.instrument)?;
        if s.kind == InstrumentKind::Spot || o.qty == 0 {
            continue;
        }
        let contracts = Decimal::from(o.qty)
            .checked_mul(s.lot)
            .ok_or(PmError::Range)?;
        let limit = Decimal::try_from_i128_with_scale(
            i128::try_from(o.price.0).map_err(|_| PmError::Range)?,
            0,
        )
        .ok()
        .and_then(|p| p.checked_mul(s.tick))
        .ok_or(PmError::Range)?;
        order_line.push(
            *line_of
                .get(&o.instrument)
                .ok_or_else(|| PmError::Ledger(format!("unknown instrument {}", o.instrument)))?,
        );
        pm_orders.push(PmOrder {
            instrument: instrument_id(o.instrument)?,
            contracts: match o.side {
                Side::Buy => contracts,
                Side::Sell => -contracts,
            },
            limit_price: limit,
        });
    }
    Ok((lines, pm_legs, pm_orders, order_line))
}

/// The scenario figures of `account` holding `positions`, with `orders`
/// counted as the admission bound of ADR 0014 section 6 (each order's loss
/// `max(0, l_os)` per scenario, the floors over every fill subset). With
/// no orders this is the requirement of the positions.
///
/// # Errors
///
/// [`PmError`].
pub fn figures(
    ledger: &Ledger,
    account: AccountId,
    positions: &BTreeMap<InstrumentId, i64>,
    orders: &[OrderRisk],
    prices: &impl Prices,
    pm: &PmParams,
    marks: &ScenarioMarks,
) -> Result<PmFigures, PmError> {
    let scale = scale_of(ledger);
    let (lines, pm_legs, pm_orders, _) = legs(ledger, positions, orders, prices)?;
    let rule = rule(pm, &lines, marks, scale)?;
    let venue = margin_rs::VenueId::new("xvenue")?;
    let requirement =
        rule.admission_requirement(account_id(account)?, venue, &pm_legs, &pm_orders)?;
    Ok(PmFigures {
        im: quanta(requirement.initial.figure, scale)?,
        mm: quanta(requirement.maintenance.figure, scale)?,
        requirement,
    })
}

/// The margin-rs rule for a liquidation plan over the positions `held`
/// (instrument, kind, mark), with the index as every option's underlying
/// price, so `plan_liquidation` targets the scenario figures (ADR 0014
/// section 4 step 3). The scenario values stay those of the marks of `t`
/// while the plan shrinks positions.
///
/// # Errors
///
/// [`PmError`].
pub(crate) fn plan_rule(
    ledger: &Ledger,
    held: &[(InstrumentId, InstrumentKind, Decimal)],
    index: Decimal,
    pm: &PmParams,
    marks: &ScenarioMarks,
) -> Result<ScenarioPm, PmError> {
    let lines: Vec<Line> = held
        .iter()
        .map(|(id, kind, mark)| Line {
            id: *id,
            kind: *kind,
            mark: *mark,
        })
        .collect();
    let mut underlying = BTreeMap::new();
    for l in &lines {
        if matches!(l.kind, InstrumentKind::Option { .. }) {
            underlying.insert(instrument_id(l.id)?, index);
        }
    }
    Ok(rule(pm, &lines, marks, scale_of(ledger))?.with_underlying_prices(underlying)?)
}

/// The collateral view of `account` under `rule` (ECON 11.1; ADR 0014
/// section 6): the ledger's view, whose `im` and `mm` are the M2 rule's
/// under [`MarginRule::M2`] and the scenario figures of the positions
/// under [`MarginRule::ScenarioPm`], with the state from those figures.
/// Collateral stays the ECON 11.1 figure under both.
///
/// # Errors
///
/// [`PmError`].
pub fn collateral_view(
    ledger: &Ledger,
    account: AccountId,
    prices: &impl Prices,
    params: &MarginParams,
    rule: &MarginRule,
    marks: &ScenarioMarks,
    previous: Option<AccountState>,
) -> Result<CollateralView, PmError> {
    collateral_view_with(ledger, account, prices, params, rule, marks, None, previous)
}

/// [`collateral_view`] with the gate's dense scenario values (see
/// [`admission_figure_with`]): the same view.
///
/// # Errors
///
/// [`PmError`].
#[expect(clippy::too_many_arguments, reason = "the view's inputs")]
pub fn collateral_view_with(
    ledger: &Ledger,
    account: AccountId,
    prices: &impl Prices,
    params: &MarginParams,
    rule: &MarginRule,
    marks: &ScenarioMarks,
    dense: Option<&DenseScenarios>,
    previous: Option<AccountState>,
) -> Result<CollateralView, PmError> {
    collateral_view_from(
        ledger, account, prices, params, rule, marks, dense, None, previous,
    )
}

/// [`collateral_view_with`] with the `im` and `mm` terms of the account's
/// incremental record (`docs/design/margin-incremental.md` step 2, E1),
/// when the record answered: the same figures, without rebuilding the
/// legs. In debug builds each is compared with today's path.
#[expect(clippy::too_many_arguments, reason = "the view's inputs")]
pub(crate) fn collateral_view_from(
    ledger: &Ledger,
    account: AccountId,
    prices: &impl Prices,
    params: &MarginParams,
    rule: &MarginRule,
    marks: &ScenarioMarks,
    dense: Option<&DenseScenarios>,
    record: Option<(SetTerms, SetTerms)>,
    previous: Option<AccountState>,
) -> Result<CollateralView, PmError> {
    let mut view = ledger
        .collateral_view(account, prices, params, previous)
        .map_err(|e| PmError::Ledger(e.to_string()))?;
    if let MarginRule::ScenarioPm(pm) = rule {
        let scale = scale_of(ledger);
        let (im, mm) = match record {
            Some((im, mm)) => {
                let figures = (quanta(im.figure, scale)?, quanta(mm.figure, scale)?);
                #[cfg(debug_assertions)]
                {
                    let positions = ledger.account_positions(account);
                    let today =
                        position_figures(ledger, account, &positions, prices, pm, marks, dense)?;
                    assert_eq!(
                        figures, today,
                        "the record's E1 of account {account} equals today's figures"
                    );
                }
                figures
            }
            None => {
                let positions = ledger.account_positions(account);
                position_figures(ledger, account, &positions, prices, pm, marks, dense)?
            }
        };
        view.im = im;
        view.mm = mm;
        view.state = AccountState::of(
            view.cash_usdc,
            view.equity,
            view.collateral,
            view.mm,
            previous,
        );
    }
    Ok(view)
}

/// The `im` and `mm` figures of `positions` alone, in cash quanta: from
/// the fast exact path where its domain holds, from margin-rs otherwise.
fn position_figures(
    ledger: &Ledger,
    account: AccountId,
    positions: &BTreeMap<InstrumentId, i64>,
    prices: &impl Prices,
    pm: &PmParams,
    marks: &ScenarioMarks,
    dense: Option<&DenseScenarios>,
) -> Result<(i128, i128), PmError> {
    let scale = scale_of(ledger);
    if let Some(dense) = dense {
        let (lines, pm_legs, pm_orders, order_line) = legs(ledger, positions, &[], prices)?;
        let fast = |set| {
            set_terms(
                set,
                pm,
                &lines,
                &pm_legs,
                &pm_orders,
                &order_line,
                dense,
                scale,
            )
        };
        if let (Some(im), Some(mm)) = (fast(Set::Initial), fast(Set::Maintenance)) {
            #[cfg(debug_assertions)]
            {
                let slow = figures(ledger, account, positions, &[], prices, pm, marks)
                    .expect("margin-rs inside the fast domain");
                assert_eq!(
                    (im.figure, mm.figure),
                    (
                        slow.requirement.initial.figure,
                        slow.requirement.maintenance.figure
                    ),
                    "the fast figures equal margin-rs's"
                );
            }
            return Ok((quanta(im.figure, scale)?, quanta(mm.figure, scale)?));
        }
    }
    let f = figures(ledger, account, positions, &[], prices, pm, marks)?;
    Ok((f.im, f.mm))
}

/// The collateral each order loses when it fills at its limit (ADR 0014
/// section 6 as amended by XM3-13b), `d_o`, in the order given. With `p`
/// the limit, `m` the mark and `Qc = |q| * lot`:
///
/// - a linear buy loses `Qc * M * (p - m)`, a sell `Qc * M * (m - p)` (its
///   `upnl` at the mark);
/// - an option buy loses `Qc * M * p` on the part that opens or adds a long
///   (a long counts zero in collateral) and `Qc * M * (p - m)` on the part
///   that closes a short (the liability `m` goes);
/// - an option sell loses `Qc * M * (m - p)` on the part that opens a short
///   and nothing on the part that closes a long (it gains `p`, ignored).
///
/// The part that closes is allocated from the position held, shared by the
/// orders of one instrument and side in the order given: each order closes
/// what the earlier ones left. A per-order allocation against the whole
/// position would count the same held contracts as closed by every order,
/// and understate the loss of a subset that opens. Spot orders lose
/// nothing here (their cash is reserved by the gate).
///
/// # Errors
///
/// [`PmError`].
pub fn collateral_losses(
    ledger: &Ledger,
    positions: &BTreeMap<InstrumentId, i64>,
    orders: &[OrderRisk],
    prices: &impl Prices,
) -> Result<Vec<Decimal>, PmError> {
    // Contracts left to close, per (instrument, side of the order).
    let mut room: BTreeMap<(InstrumentId, bool), u64> = BTreeMap::new();
    let mut out = Vec::with_capacity(orders.len());
    for o in orders {
        let spec = ledger
            .instrument_spec(o.instrument)
            .map(|s| {
                let s = s.spec();
                Spec {
                    kind: s.kind,
                    lot: s.lot,
                    contract_size: s.contract_size,
                    tick: s.tick,
                }
            })
            .ok_or_else(|| PmError::Ledger(format!("unknown instrument {}", o.instrument)))?;
        if spec.kind == InstrumentKind::Spot || o.qty == 0 {
            out.push(Decimal::ZERO);
            continue;
        }
        let m = prices
            .mark(o.instrument)
            .ok_or(PmError::MissingMark(o.instrument))?;
        let p = Decimal::try_from_i128_with_scale(
            i128::try_from(o.price.0).map_err(|_| PmError::Range)?,
            0,
        )
        .ok()
        .and_then(|p| p.checked_mul(spec.tick))
        .ok_or(PmError::Range)?;
        let unit = spec
            .lot
            .checked_mul(spec.contract_size)
            .ok_or(PmError::Range)?;
        let value = |lots: u64, price: Decimal| -> Result<Decimal, PmError> {
            Decimal::from(lots)
                .checked_mul(unit)
                .and_then(|v| v.checked_mul(price))
                .ok_or(PmError::Range)
        };
        let buy = o.side == Side::Buy;
        let d = match spec.kind {
            InstrumentKind::Option { .. } => {
                let held = positions.get(&o.instrument).copied().unwrap_or(0);
                // A buy closes a short, a sell closes a long.
                let closable = if buy { (-held).max(0) } else { held.max(0) }.unsigned_abs();
                let left = room.entry((o.instrument, buy)).or_insert(closable);
                let close = o.qty.min(*left);
                *left -= close;
                let open = o.qty - close;
                let diff = |a: Decimal, b: Decimal| a.checked_sub(b).ok_or(PmError::Range);
                if buy {
                    value(close, diff(p, m)?)?
                        .checked_add(value(open, p)?)
                        .ok_or(PmError::Range)?
                } else {
                    value(open, diff(m, p)?)?
                }
            }
            _ => {
                let diff = if buy {
                    p.checked_sub(m)
                } else {
                    m.checked_sub(p)
                };
                value(o.qty, diff.ok_or(PmError::Range)?)?
            }
        };
        out.push(d);
    }
    Ok(out)
}

/// The admission figure of ADR 0014 section 6 as amended by XM3-13b, in
/// cash quanta: `round_up(max(D_adm, S) + F_adm + G_adm)`, where `S =
/// max(0, max_s(R_s + sum_o max(0, l_os)))` and the floors are margin-rs's
/// exact breakdown, and `D_adm = sum_o max(0, d_o)`
/// ([`collateral_losses`]). One rounding up to `c_q`.
///
/// Why `D_adm`: after any subset `S` of fills, collateral falls by at most
/// `sum_S d_o` and each `l_os` is exactly the change of `R_s` plus `d_o`,
/// so `collateral - D >= max(0, R'_s) + F' + G'` for every subset follows
/// from `collateral >= max(D_adm, max_s(R_s + sum max(0, l_os))) + F_adm +
/// G_adm`. Without `D_adm`, a very negative `R_s` (long options at full
/// value) absorbs a fill's loss and the account can fall below its
/// requirement on the fill.
///
/// # Errors
///
/// [`PmError`].
pub fn admission_figure(
    ledger: &Ledger,
    account: AccountId,
    positions: &BTreeMap<InstrumentId, i64>,
    orders: &[OrderRisk],
    prices: &impl Prices,
    pm: &PmParams,
    marks: &ScenarioMarks,
) -> Result<i128, PmError> {
    admission_figure_with(ledger, account, positions, orders, prices, pm, marks, None)
}

/// [`admission_figure`] with the dense scenario values the gate keeps
/// beside `marks`: the margin-rs terms come from
/// the fixed-point figures of [`crate::scenario_exact`] where its domain holds, from
/// margin-rs otherwise, the same exact values either way.
///
/// # Errors
///
/// [`PmError`].
#[expect(clippy::too_many_arguments, reason = "the rule's inputs")]
pub fn admission_figure_with(
    ledger: &Ledger,
    account: AccountId,
    positions: &BTreeMap<InstrumentId, i64>,
    orders: &[OrderRisk],
    prices: &impl Prices,
    pm: &PmParams,
    marks: &ScenarioMarks,
    dense: Option<&DenseScenarios>,
) -> Result<i128, PmError> {
    let total = admission_exact(ledger, account, positions, orders, prices, pm, marks, dense)?;
    quanta(
        total.round_dp_with_strategy(
            scale_of(ledger),
            rust_decimal::RoundingStrategy::ToPositiveInfinity,
        ),
        scale_of(ledger),
    )
}

/// The admission figure of [`admission_figure`] from its unrounded value
/// `total`: rounded up once to the cash quantum, in cash quanta.
pub(crate) fn admission_quanta(ledger: &Ledger, total: Decimal) -> Result<i128, PmError> {
    quanta(
        total.round_dp_with_strategy(
            scale_of(ledger),
            rust_decimal::RoundingStrategy::ToPositiveInfinity,
        ),
        scale_of(ledger),
    )
}

/// The fast exact `im` terms of `positions` with `orders`, or `None`
/// outside the domain of [`crate::scenario_exact`] (margin-rs then
/// computes them): for tests that the fast path runs and agrees.
///
/// # Errors
///
/// [`PmError`] from building the legs.
pub fn fast_initial_terms(
    ledger: &Ledger,
    positions: &BTreeMap<InstrumentId, i64>,
    orders: &[OrderRisk],
    prices: &impl Prices,
    pm: &PmParams,
    dense: &DenseScenarios,
) -> Result<Option<SetTerms>, PmError> {
    let (lines, pm_legs, pm_orders, order_line) = legs(ledger, positions, orders, prices)?;
    Ok(set_terms(
        Set::Initial,
        pm,
        &lines,
        &pm_legs,
        &pm_orders,
        &order_line,
        dense,
        scale_of(ledger),
    ))
}

/// The amended admission figure before its one rounding:
/// `max(D_adm, S) + F_adm + G_adm`, exact.
#[expect(clippy::too_many_arguments, reason = "the rule's inputs")]
pub(crate) fn admission_exact(
    ledger: &Ledger,
    account: AccountId,
    positions: &BTreeMap<InstrumentId, i64>,
    orders: &[OrderRisk],
    prices: &impl Prices,
    pm: &PmParams,
    marks: &ScenarioMarks,
    dense: Option<&DenseScenarios>,
) -> Result<Decimal, PmError> {
    let terms = match dense {
        Some(dense) => {
            let (lines, pm_legs, pm_orders, order_line) = legs(ledger, positions, orders, prices)?;
            let fast = set_terms(
                Set::Initial,
                pm,
                &lines,
                &pm_legs,
                &pm_orders,
                &order_line,
                dense,
                scale_of(ledger),
            );
            #[cfg(debug_assertions)]
            if let Some(f) = fast {
                let slow = figures(ledger, account, positions, orders, prices, pm, marks)
                    .expect("margin-rs inside the fast domain");
                let b = &slow.requirement.initial;
                assert_eq!(
                    (
                        f.scenario_loss,
                        f.short_option_floor,
                        f.linear_floor,
                        f.figure
                    ),
                    (
                        b.scenario_loss,
                        b.short_option_floor,
                        b.linear_floor,
                        b.figure
                    ),
                    "the fast terms equal margin-rs's"
                );
            }
            fast
        }
        None => None,
    };
    let terms = match terms {
        Some(t) => t,
        None => {
            let f = figures(ledger, account, positions, orders, prices, pm, marks)?;
            let b = &f.requirement.initial;
            SetTerms {
                scenario_loss: b.scenario_loss,
                short_option_floor: b.short_option_floor,
                linear_floor: b.linear_floor,
                figure: b.figure,
            }
        }
    };
    let d = collateral_losses(ledger, positions, orders, prices)?
        .into_iter()
        .try_fold(Decimal::ZERO, |acc, d| {
            acc.checked_add(d.max(Decimal::ZERO))
        })
        .ok_or(PmError::Range)?;
    d.max(terms.scenario_loss)
        .checked_add(terms.short_option_floor)
        .and_then(|v| v.checked_add(terms.linear_floor))
        .ok_or(PmError::Range)
}

/// The risk-reducing exception under the scenario rule (ADR 0014 section 6
/// as amended by XM3-13b): beside the ECON 11.2 per-instrument test, which
/// the caller applies, the order filled at its limit must not raise the
/// admission requirement minus collateral, with the account's resting
/// orders `resting` (without `order`) kept on both sides:
/// `d_o + B(P', O) <= B(P, O)`, exact before rounding, with `B` the amended
/// admission figure ([`admission_figure`] before rounding), `P` the
/// positions held and `P'` those after the fill.
///
/// With no resting orders `B` is the `im` figure of the positions, and the
/// test is `max(d_o, max_s(R_s + l_os)) + F' + G' <= req` with the floors
/// `F'`, `G'` of the filled position and `req = max(0, max_s R_s) + F + G`
/// (for one order `R_s + l_os = R'_s + d_o`). The admission bounds of the order itself are
/// not used: `G_adm` counts its notional, so a plain reduction would fail.
/// Keeping the resting orders closes two gaps of a test on the order
/// alone: a sale split into orders that are each exempt, and a reduction
/// that removes the cover of a resting order.
///
/// # Errors
///
/// [`PmError`].
#[expect(clippy::too_many_arguments, reason = "the rule's inputs")]
pub fn reduces_risk(
    ledger: &Ledger,
    account: AccountId,
    positions: &BTreeMap<InstrumentId, i64>,
    order: &OrderRisk,
    resting: &[OrderRisk],
    prices: &impl Prices,
    pm: &PmParams,
    marks: &ScenarioMarks,
) -> Result<bool, PmError> {
    reduces_risk_with(
        ledger, account, positions, order, resting, prices, pm, marks, None,
    )
}

/// [`reduces_risk`] with the gate's dense scenario values (see
/// [`admission_figure_with`]).
///
/// # Errors
///
/// [`PmError`].
#[expect(clippy::too_many_arguments, reason = "the rule's inputs")]
pub fn reduces_risk_with(
    ledger: &Ledger,
    account: AccountId,
    positions: &BTreeMap<InstrumentId, i64>,
    order: &OrderRisk,
    resting: &[OrderRisk],
    prices: &impl Prices,
    pm: &PmParams,
    marks: &ScenarioMarks,
    dense: Option<&DenseScenarios>,
) -> Result<bool, PmError> {
    let mut after = positions.clone();
    let q = i64::try_from(order.qty).map_err(|_| PmError::Range)?;
    let held = after.entry(order.instrument).or_insert(0);
    *held = match order.side {
        Side::Buy => held.checked_add(q),
        Side::Sell => held.checked_sub(q),
    }
    .ok_or(PmError::Range)?;
    after.retain(|_, q| *q != 0);
    let before = admission_exact(
        ledger, account, positions, resting, prices, pm, marks, dense,
    )?;
    let filled = admission_exact(ledger, account, &after, resting, prices, pm, marks, dense)?;
    let d = collateral_losses(ledger, positions, std::slice::from_ref(order), prices)?
        .first()
        .copied()
        .unwrap_or(Decimal::ZERO);
    Ok(d.checked_add(filled).ok_or(PmError::Range)? <= before)
}
