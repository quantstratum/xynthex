//! The scenario rule's figures in fixed-point integers (XM4-00):
//! the exact `S`, `F` and `G` of the `im` set that margin-rs `scenario-pm/2`
//! computes in 768-bit integers, for the amended admission bound of ADR 0014
//! section 6 ([`crate::scenario_margin::admission_figure`]).
//!
//! **Why.** Each admission under `xynthex-scenario-pm/1` evaluated the
//! account's legs and every resting order over both scenario sets through
//! margin-rs, up to three times (the reducing test twice, the bound once):
//! 85 % of R-M3's wall time, mostly in the wide products, for figures whose
//! inputs have a few decimals each.
//!
//! **Exactness.** The figures here are the same exact values, not an
//! approximation:
//!
//! - every input is the very `Decimal` margin-rs would receive (the legs,
//!   orders and linear scenario values are built by the same code), and
//!   every product and sum is exact in `i128` at one scale `K`, the largest
//!   scale of any product margin-rs forms over either set;
//! - the fast path runs only inside a domain where margin-rs cannot fail and
//!   its results are the exact ones: every margin-rs validation passes, `K`
//!   is at most 28, and a bound `A` on the magnitude of every sum it forms
//!   (both sets, both figures, the floors with a rate of 1) is below `2^96`
//!   units of `10^-K`, so every margin-rs conversion to `Decimal` is
//!   representable; and the rule margin-rs would build is one it accepts:
//!   the cash scale at most 18, the four floor rates in `[0, 1]`, both
//!   price grids and the volatility moves non-empty, and the dense table
//!   built for these grids ([`DenseScenarios::built_for`]). Outside that domain it returns `None` and the caller
//!   asks margin-rs, which then gives the same result or the same error as
//!   before;
//! - the maintenance set is not evaluated: the admission bound reads the
//!   `im` breakdown only, and inside the domain the `mm` figure cannot fail.
//!
//! In debug builds the caller compares every fast result with margin-rs's.

use std::collections::BTreeMap;

use margin_rs::rules::{PmLeg, PmLegKind, PmOrder};
use xynthex_types::{Decimal, InstrumentId, InstrumentKind};

use crate::scenario_margin::{Line, OptionScenarios, PmParams, ScenarioMarks};

/// One option's scenario values in `im` grid order, with what the domain
/// test needs from both grids.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DenseOption {
    /// The values of the `im` scenarios, in index order.
    pub(crate) im: Vec<Decimal>,
    /// The values of the `mm` scenarios, in index order.
    pub(crate) mm: Vec<Decimal>,
    /// Every point of both grids has a value of at least zero.
    pub(crate) complete: bool,
    /// The largest value over both grids.
    pub(crate) max: Decimal,
    /// The largest scale of a value over both grids.
    pub(crate) max_scale: u32,
}

/// The scenario values of every marked option in the dense form the fast
/// path reads, kept beside [`ScenarioMarks`] by the gate.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DenseScenarios {
    /// The grids the table was built for: `im` and `mm` price moves and
    /// the volatility moves. A table is read only under the same grids.
    grids: Option<(Vec<Decimal>, Vec<Decimal>, Vec<Decimal>)>,
    options: BTreeMap<InstrumentId, DenseOption>,
}

impl DenseScenarios {
    /// No values.
    #[must_use]
    pub const fn new_empty() -> Self {
        Self {
            grids: None,
            options: BTreeMap::new(),
        }
    }

    /// True when the table was built for the grids of `pm`.
    #[must_use]
    pub fn built_for(&self, pm: &PmParams) -> bool {
        self.grids.as_ref().is_some_and(|(im, mm, v)| {
            *im == pm.im_price_moves && *mm == pm.mm_price_moves && *v == pm.vol_moves
        })
    }

    /// The dense form of `marks` under `pm`.
    #[must_use]
    pub fn new(pm: &PmParams, marks: &ScenarioMarks) -> Self {
        let mut out = Self {
            grids: Some((
                pm.im_price_moves.clone(),
                pm.mm_price_moves.clone(),
                pm.vol_moves.clone(),
            )),
            options: BTreeMap::new(),
        };
        for (id, values) in marks {
            out.set(pm, *id, values);
        }
        out
    }

    /// Records option `id`'s values.
    /// A table built for other grids is cleared first.
    pub fn set(&mut self, pm: &PmParams, id: InstrumentId, values: &OptionScenarios) {
        if !self.built_for(pm) {
            self.options.clear();
            self.grids = Some((
                pm.im_price_moves.clone(),
                pm.mm_price_moves.clone(),
                pm.vol_moves.clone(),
            ));
        }
        let (im_grid, mm_grid) = (pm.im_grid(), pm.mm_grid());
        let mut complete = true;
        let mut pick = |grid: &[(Decimal, Decimal)]| {
            let mut out = Vec::with_capacity(grid.len());
            for p in grid {
                match values.get(p) {
                    Some(v) => out.push(*v),
                    None => complete = false,
                }
            }
            out
        };
        let (im, mm) = (pick(&im_grid), pick(&mm_grid));
        let (mut max, mut max_scale) = (Decimal::ZERO, 0);
        for p in im_grid.iter().chain(&mm_grid) {
            match values.get(p) {
                Some(v) if *v >= Decimal::ZERO => {
                    max = max.max(*v);
                    max_scale = max_scale.max(v.scale());
                }
                _ => complete = false,
            }
        }
        self.options.insert(
            id,
            DenseOption {
                im,
                mm,
                complete,
                max,
                max_scale,
            },
        );
    }

    /// Forgets option `id`'s values.
    pub fn remove(&mut self, id: InstrumentId) {
        self.options.remove(&id);
    }

    /// Option `id`'s dense values, if any.
    pub(crate) fn option(&self, id: InstrumentId) -> Option<&DenseOption> {
        self.options.get(&id)
    }
}

/// Which scenario set a figure is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Set {
    /// `im`.
    Initial,
    /// `mm`.
    Maintenance,
}

/// The exact terms of one set, as margin-rs's breakdown gives them: `max(0, max_s R'_s)` with the
/// orders' positive contributions, `F` and `G`, as margin-rs's
/// [`margin_rs::rules::PmBreakdown`] gives them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SetTerms {
    /// `scenario_loss`.
    pub scenario_loss: Decimal,
    /// `short_option_floor`.
    pub short_option_floor: Decimal,
    /// `linear_floor`.
    pub linear_floor: Decimal,
    /// `figure`: their sum rounded up once to the cash scale.
    pub figure: Decimal,
}

/// The fixed point of one `Decimal`: its mantissa as `10^-scale` units.
fn fixed(d: Decimal, scale: u32) -> Option<i128> {
    let up = scale.checked_sub(d.scale())?;
    d.mantissa().checked_mul(10_i128.checked_pow(up)?)
}

/// `d` times `10^up`.
fn shift(v: i128, up: u32) -> Option<i128> {
    v.checked_mul(10_i128.checked_pow(up)?)
}

const LIMIT: i128 = 1 << 96;

/// Per line: the contracts' scale, the values of the line.
struct LineData {
    /// `contracts * multiplier` at scale `lot + m` (the leg).
    qm: i128,
    /// The multiplier's mantissa.
    m: i128,
    /// The scale of contracts on this line (legs and orders).
    lot: u32,
    /// The `im` scenario values at scale `K - lot - m_scale`.
    x: Vec<i128>,
    /// The mark at the same scale.
    x0: i128,
    /// A leg valued at its full scenario value (a long option, v2).
    full: bool,
}

/// The exact `im` terms, or `None` outside the domain of the module docs.
/// `lines`, `legs` and `orders` are [`crate::scenario_margin::legs`]'s,
/// `order_line` each order's line; `cash_scale` the rounding scale.
#[must_use]
#[expect(clippy::too_many_lines, reason = "one evaluation, kept in one place")]
#[expect(clippy::too_many_arguments, reason = "the rule's inputs")]
pub(crate) fn set_terms(
    set: Set,
    pm: &PmParams,
    lines: &[Line],
    legs: &[PmLeg],
    orders: &[PmOrder],
    order_line: &[usize],
    dense: &DenseScenarios,
    cash_scale: u32,
) -> Option<SetTerms> {
    // margin-rs's rule construction refuses these (`scenario_pm_v2`): a
    // scale above 18, a rate outside [0, 1], an empty scenario set. The
    // core's rule then fails, so the fast path must not answer.
    let unit = |r: Decimal| r >= Decimal::ZERO && r <= Decimal::ONE;
    if cash_scale > 18
        || !unit(pm.short_option_floor_im)
        || !unit(pm.short_option_floor_mm)
        || !unit(pm.linear_spread_floor_im)
        || !unit(pm.linear_spread_floor_mm)
        || pm.im_price_moves.is_empty()
        || pm.mm_price_moves.is_empty()
        || pm.vol_moves.is_empty()
        || !dense.built_for(pm)
    {
        return None;
    }
    let (im_x, mm_x) = (&pm.im_price_moves, &pm.mm_price_moves);
    let vols = pm.vol_moves.len();
    let (set_x, short_rate, linear_rate) = match set {
        Set::Initial => (im_x, pm.short_option_floor_im, pm.linear_spread_floor_im),
        Set::Maintenance => (mm_x, pm.short_option_floor_mm, pm.linear_spread_floor_mm),
    };
    let n_im = set_x.len().checked_mul(vols)?;
    let rate_scale = pm
        .short_option_floor_im
        .scale()
        .max(pm.short_option_floor_mm.scale())
        .max(pm.linear_spread_floor_im.scale())
        .max(pm.linear_spread_floor_mm.scale());

    // Validation as margin-rs's, and the values and scales of each line.
    let mut lot = vec![0_u32; lines.len()];
    let mut im_values: Vec<Vec<Decimal>> = Vec::with_capacity(lines.len());
    let mut x_max: Vec<Decimal> = Vec::with_capacity(lines.len());
    let mut x_scale = vec![0_u32; lines.len()];
    for (i, (line, leg)) in lines.iter().zip(legs).enumerate() {
        if leg.multiplier <= Decimal::ZERO {
            return None;
        }
        lot[i] = leg.contracts.scale();
        match (line.kind, leg.kind) {
            (InstrumentKind::Option { .. }, PmLegKind::Option { underlying_price }) => {
                if leg.mark < Decimal::ZERO || underlying_price <= Decimal::ZERO {
                    return None;
                }
                let d = dense.options.get(&line.id)?;
                let values = match set {
                    Set::Initial => &d.im,
                    Set::Maintenance => &d.mm,
                };
                if !d.complete || values.len() != n_im {
                    return None;
                }
                im_values.push(values.clone());
                x_max.push(d.max);
                x_scale[i] = d.max_scale;
            }
            (InstrumentKind::Option { .. }, PmLegKind::Linear) | (_, PmLegKind::Option { .. }) => {
                return None;
            }
            (_, PmLegKind::Linear) => {
                if leg.mark <= Decimal::ZERO {
                    return None;
                }
                // The values margin-rs receives: `m * (1 + x)`, as the
                // rule is built, for both grids.
                let value = |x: &Decimal| Decimal::ONE.checked_add(*x)?.checked_mul(line.mark);
                let mut im = Vec::with_capacity(n_im);
                for x in set_x {
                    let v = value(x)?;
                    for _ in 0..vols {
                        im.push(v);
                    }
                }
                let (mut max, mut scale) = (Decimal::ZERO, 0);
                for x in im_x.iter().chain(mm_x) {
                    let v = value(x)?;
                    if v <= Decimal::ZERO {
                        return None;
                    }
                    max = max.max(v);
                    scale = scale.max(v.scale());
                }
                im_values.push(im);
                x_max.push(max);
                x_scale[i] = scale;
            }
        }
    }
    let mut limit_scale = vec![0_u32; lines.len()];
    for (o, &i) in orders.iter().zip(order_line) {
        let leg = legs.get(i)?;
        if leg.instrument != o.instrument || o.contracts.is_zero() {
            return None;
        }
        let valid = match leg.kind {
            PmLegKind::Linear => o.limit_price > Decimal::ZERO,
            PmLegKind::Option { .. } => o.limit_price >= Decimal::ZERO,
        };
        if !valid {
            return None;
        }
        lot[i] = lot[i].max(o.contracts.scale());
        limit_scale[i] = limit_scale[i].max(o.limit_price.scale());
    }
    if orders.len() != order_line.len() {
        return None;
    }

    // `K`: the largest scale of a product margin-rs forms.
    let mut k = cash_scale;
    for (i, leg) in legs.iter().enumerate() {
        let base = lot[i].checked_add(leg.multiplier.scale())?;
        let prices = x_scale[i].max(leg.mark.scale()).max(limit_scale[i]);
        k = k.max(base.checked_add(prices)?);
        let floor = match leg.kind {
            PmLegKind::Option { underlying_price } => underlying_price.scale(),
            PmLegKind::Linear => leg.mark.scale(),
        };
        k = k.max(base.checked_add(floor)?.checked_add(rate_scale)?);
    }
    if k > 28 {
        return None;
    }

    // The line data at `K`, and the bound `A`.
    let mut data = Vec::with_capacity(lines.len());
    let mut bound: i128 = 0;
    for (i, leg) in legs.iter().enumerate() {
        let ms = leg.multiplier.scale();
        let m = leg.multiplier.mantissa();
        let xs = k.checked_sub(lot[i])?.checked_sub(ms)?;
        let q = fixed(leg.contracts, lot[i])?;
        let x = im_values[i]
            .iter()
            .map(|v| fixed(*v, xs))
            .collect::<Option<Vec<_>>>()?;
        let x0 = fixed(leg.mark, xs)?;
        let xm = fixed(x_max[i], xs)?;
        let full = matches!(leg.kind, PmLegKind::Option { .. }) && leg.contracts > Decimal::ZERO;
        let qm = q.checked_mul(m)?;
        // |Q| M (max X + X0), and for the floors |Q| M U or 2 |Q| M X0.
        let extra = match leg.kind {
            PmLegKind::Option { underlying_price } => fixed(underlying_price, xs)?,
            PmLegKind::Linear => x0.checked_mul(2)?,
        };
        let size = qm.checked_abs()?;
        bound = bound.checked_add(size.checked_mul(xm.checked_add(x0)?.checked_add(extra)?)?)?;
        data.push(LineData {
            qm,
            m,
            lot: lot[i],
            x,
            x0,
            full,
        });
    }
    let mut order_c = Vec::with_capacity(orders.len());
    let mut order_lim = Vec::with_capacity(orders.len());
    for (o, &i) in orders.iter().zip(order_line) {
        let d = &data[i];
        let xs = k
            .checked_sub(d.lot)?
            .checked_sub(legs[i].multiplier.scale())?;
        let c = fixed(o.contracts, d.lot)?.checked_mul(d.m)?;
        let lim = fixed(o.limit_price, xs)?;
        let xm = fixed(x_max[i], xs)?;
        let extra = match legs[i].kind {
            PmLegKind::Option { underlying_price } => fixed(underlying_price, xs)?,
            PmLegKind::Linear => d.x0.checked_mul(2)?,
        };
        bound = bound.checked_add(
            c.checked_abs()?
                .checked_mul(xm.checked_add(lim)?.checked_add(extra)?)?,
        )?;
        order_c.push(c);
        order_lim.push(lim);
    }
    if bound >= LIMIT {
        return None;
    }

    // `R_s` plus the positive order contributions, per scenario: below the
    // bound, so no sum overflows.
    let mut worst: Option<i128> = None;
    for s in 0..n_im {
        let mut total: i128 = 0;
        for d in &data {
            let xs = d.x[s];
            total += if d.full {
                -(d.qm * xs)
            } else {
                d.qm * (d.x0 - xs)
            };
        }
        for (j, &i) in order_line.iter().enumerate() {
            let c = order_c[j] * (order_lim[j] - data[i].x[s]);
            if c > 0 {
                total += c;
            }
        }
        if worst.is_none_or(|w| total > w) {
            worst = Some(total);
        }
    }
    let scenario_loss = worst?.max(0);

    // `F`: `rate * max(0, -(Q + sum of the sells)) * M * U` per option line.
    let mut sells = vec![0_i128; lines.len()];
    for (j, &i) in order_line.iter().enumerate() {
        let q = fixed(orders[j].contracts, data[i].lot)?;
        if q < 0 {
            sells[i] += q;
        }
    }
    let mut short_floor: i128 = 0;
    for (i, leg) in legs.iter().enumerate() {
        let PmLegKind::Option { underlying_price } = leg.kind else {
            continue;
        };
        let d = &data[i];
        let net = fixed(leg.contracts, d.lot)? + sells[i];
        let short = (-net).max(0);
        if short != 0 {
            let r = short_rate;
            let scale = d.lot + leg.multiplier.scale() + underlying_price.scale() + r.scale();
            let v = short
                .checked_mul(d.m)?
                .checked_mul(underlying_price.mantissa())?
                .checked_mul(r.mantissa())?;
            short_floor = short_floor.checked_add(shift(v, k.checked_sub(scale)?)?)?;
        }
    }

    // `G` (v2): `rate * (gross - max(0, |net| - against))` at the marks.
    let notional = |i: usize, contracts: i128| -> Option<i128> {
        contracts.checked_mul(data[i].m)?.checked_mul(data[i].x0)
    };
    let mut net: i128 = 0;
    let mut gross: i128 = 0;
    for (i, leg) in legs.iter().enumerate() {
        if leg.kind == PmLegKind::Linear {
            let n = notional(i, fixed(leg.contracts, data[i].lot)?)?;
            net += n;
            gross += n.abs();
        }
    }
    let mut against: i128 = 0;
    for (j, &i) in order_line.iter().enumerate() {
        if legs[i].kind != PmLegKind::Linear {
            continue;
        }
        let q = fixed(orders[j].contracts, data[i].lot)?;
        let n = notional(i, q.abs())?;
        gross += n;
        if (q > 0 && net < 0) || (q < 0 && net > 0) {
            against += n;
        }
    }
    let spread = gross - (net.abs() - against).max(0);
    // `spread` is at `K`, at least the rate's scale above its own (`K`
    // covers every floor product), so the rate's mantissa over
    // `10^rate_scale` keeps it exact at `K`.
    let r = linear_rate;
    let unit = 10_i128.checked_pow(r.scale())?;
    let v = spread.checked_mul(r.mantissa())?;
    if v % unit != 0 {
        return None;
    }
    let linear = v / unit;
    // The figure: `S + F + G`, at least zero, rounded up once to the cash
    // scale (margin-rs rounds away from zero).
    let total = scenario_loss + short_floor + linear;
    let unit = 10_i128.checked_pow(k.checked_sub(cash_scale)?)?;
    let figure = (total + unit - 1).div_euclid(unit);
    let dec = |v: i128, scale: u32| Decimal::try_from_i128_with_scale(v, scale).ok();
    Some(SetTerms {
        scenario_loss: dec(scenario_loss, k)?,
        short_option_floor: dec(short_floor, k)?,
        linear_floor: dec(linear, k)?,
        figure: dec(figure, cash_scale)?,
    })
}
