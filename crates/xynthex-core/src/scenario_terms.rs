//! The terms of the incremental scenario figures
//! (`docs/design/margin-incremental.md` sections 4 and 5, step 1b): per
//! account, every line's contribution to the integers `set_terms` forms,
//! kept at one storage scale `K*`, and the evaluations E1 to E4 answered
//! from their sums.
//!
//! **A line's contribution** (section 4.2) is computed whole from the
//! record's position, orders and mark of that line, and swapped into the
//! account's sums when the line goes stale (a journal or mark write touched
//! it). Its parts, at `K*`, are those `set_terms` forms for that line:
//!
//! - per set and scenario, the position's `R_s` term and the orders'
//!   `max(0, c (lim - X_s))`;
//! - the short option floor without the index and the rate:
//!   `short m 10^(K* - lot - ms)`, without and with the resting sells;
//! - the bound `A`: its index part `|q m| 10^(K* - lot - ms)` (and the
//!   orders' `|c|`), and the rest;
//! - the linear floor's notionals: the position's signed and absolute, the
//!   resting buys' and sells'.
//!
//! **An evaluation** (section 5) differs from the record in one line at
//! most: the candidate's instrument (an order appended, a fill, a replaced
//! order taken out). It takes the sums without that line, adds the line as
//! the evaluation sees it (at a larger scale if it needs one, multiplying
//! the rest up exactly), and divides down exactly to its own `K`: every
//! term of a line the evaluation reads is a multiple of `10^(K* - K)`. The
//! index enters only at evaluation (the floors and `A` are factorized, and
//! the option lines' base scales are kept apart for `K`). It answers only
//! where `set_terms` would answer that evaluation, and returns `None`
//! wherever it cannot represent a value; the caller then takes today's
//! path. `D` is kept per (instrument, side) group, in `OrderId` order.

use std::collections::{BTreeMap, BTreeSet};

use xynthex_types::{AccountId, Decimal, InstrumentId, InstrumentKind, OrderId};

use crate::ledger::Ledger;
use crate::ledger::collateral::{OrderRisk, Prices};
use crate::scenario_exact::{DenseScenarios, SetTerms};
use crate::scenario_incremental::{AccountPm, OrderRec};
use crate::scenario_margin::{self, PmParams};

/// The bound of the fast domain: every sum below `2^96` units of `10^-K`.
const LIMIT: i128 = 1 << 96;

/// The two scenario sets: `im` (0) and `mm` (1).
const SETS: [usize; 2] = [0, 1];

fn pow10(e: u32) -> Option<i128> {
    10_i128.checked_pow(e)
}

/// The fixed point of `d` at `scale`, as `set_terms` forms it.
fn fixed(d: Decimal, scale: u32) -> Option<i128> {
    let up = scale.checked_sub(d.scale())?;
    d.mantissa().checked_mul(pow10(up)?)
}

/// `v` times `10^(to - from)`: checked up, exact down. Every term an
/// evaluation divides down is a multiple of the unit (module docs), so an
/// inexact division is a bug: it panics in debug builds
/// and returns `None` in release, where the evaluation then takes
/// today's path.
fn rescale(v: i128, from: u32, to: u32) -> Option<i128> {
    if to >= from {
        v.checked_mul(pow10(to - from)?)
    } else {
        let unit = pow10(from - to)?;
        let exact = v % unit == 0;
        debug_assert!(exact, "an inexact divide-down of {v} by 10^{}", from - to);
        exact.then(|| v / unit)
    }
}

/// The spec fields the rule reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Spec {
    kind: InstrumentKind,
    lot: Decimal,
    contract_size: Decimal,
    tick: Decimal,
}

fn spec_of(ledger: &Ledger, id: InstrumentId) -> Option<Spec> {
    ledger.instrument_spec(id).map(|s| {
        let s = s.spec();
        Spec {
            kind: s.kind,
            lot: s.lot,
            contract_size: s.contract_size,
            tick: s.tick,
        }
    })
}

/// The order's signed contracts and limit, as `legs` builds them.
fn decimals(o: &OrderRec, spec: &Spec) -> Option<(Decimal, Decimal)> {
    let contracts = Decimal::from(o.qty).checked_mul(spec.lot)?;
    let limit = Decimal::try_from_i128_with_scale(i128::try_from(o.price.0).ok()?, 0)
        .ok()?
        .checked_mul(spec.tick)?;
    Some((if o.buy { contracts } else { -contracts }, limit))
}

/// What an evaluation reads beside the record.
pub(crate) struct Env<'a, P: Prices> {
    pub(crate) ledger: &'a Ledger,
    pub(crate) prices: &'a P,
    pub(crate) pm: &'a PmParams,
    pub(crate) dense: &'a DenseScenarios,
}

impl<P: Prices> Env<'_, P> {
    fn cash_scale(&self) -> u32 {
        self.ledger.cash_quantum().dp()
    }

    fn rate_scale(&self) -> u32 {
        let pm = self.pm;
        pm.short_option_floor_im
            .scale()
            .max(pm.short_option_floor_mm.scale())
            .max(pm.linear_spread_floor_im.scale())
            .max(pm.linear_spread_floor_mm.scale())
    }

    /// The rule-wide conditions of `set_terms`'s domain.
    fn rule_ok(&self) -> bool {
        let unit = |r: Decimal| r >= Decimal::ZERO && r <= Decimal::ONE;
        let pm = self.pm;
        self.cash_scale() <= 18
            && unit(pm.short_option_floor_im)
            && unit(pm.short_option_floor_mm)
            && unit(pm.linear_spread_floor_im)
            && unit(pm.linear_spread_floor_mm)
            && !pm.im_price_moves.is_empty()
            && !pm.mm_price_moves.is_empty()
            && !pm.vol_moves.is_empty()
            && self.dense.built_for(pm)
    }

    fn counts(&self) -> [usize; 2] {
        let v = self.pm.vol_moves.len();
        [
            self.pm.im_price_moves.len() * v,
            self.pm.mm_price_moves.len() * v,
        ]
    }

    fn rates(&self, set: usize) -> (Decimal, Decimal) {
        let pm = self.pm;
        if set == 0 {
            (pm.short_option_floor_im, pm.linear_spread_floor_im)
        } else {
            (pm.short_option_floor_mm, pm.linear_spread_floor_mm)
        }
    }
}

/// One line's contribution at `K*`. `_pos` fields read the position only.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Contrib {
    p: [Vec<i128>; 2],
    o: [Vec<i128>; 2],
    tau_pos: i128,
    tau_all: i128,
    w_pos: i128,
    w_ord: i128,
    a_pos: i128,
    a_ord: i128,
    net: i128,
    gross: i128,
    buys: i128,
    sells: i128,
}

impl Contrib {
    fn zero(n: [usize; 2]) -> Self {
        Self {
            p: [vec![0; n[0]], vec![0; n[1]]],
            o: [vec![0; n[0]], vec![0; n[1]]],
            ..Self::default()
        }
    }

    /// `self += sign * other`, checked.
    fn add(&mut self, other: &Self, sign: i128) -> Option<()> {
        let f = |a: &mut i128, b: i128| -> Option<()> {
            *a = a.checked_add(b.checked_mul(sign)?)?;
            Some(())
        };
        for set in SETS {
            for (a, b) in self.p[set].iter_mut().zip(&other.p[set]) {
                f(a, *b)?;
            }
            for (a, b) in self.o[set].iter_mut().zip(&other.o[set]) {
                f(a, *b)?;
            }
        }
        f(&mut self.tau_pos, other.tau_pos)?;
        f(&mut self.tau_all, other.tau_all)?;
        f(&mut self.w_pos, other.w_pos)?;
        f(&mut self.w_ord, other.w_ord)?;
        f(&mut self.a_pos, other.a_pos)?;
        f(&mut self.a_ord, other.a_ord)?;
        f(&mut self.net, other.net)?;
        f(&mut self.gross, other.gross)?;
        f(&mut self.buys, other.buys)?;
        f(&mut self.sells, other.sells)?;
        Some(())
    }

    /// Every part times `10^(to - from)`, `to >= from`.
    fn up(&self, from: u32, to: u32) -> Option<Self> {
        let u = |v: i128| rescale(v, from, to);
        let vec = |v: &[i128]| v.iter().map(|x| u(*x)).collect::<Option<Vec<_>>>();
        Some(Self {
            p: [vec(&self.p[0])?, vec(&self.p[1])?],
            o: [vec(&self.o[0])?, vec(&self.o[1])?],
            tau_pos: u(self.tau_pos)?,
            tau_all: u(self.tau_all)?,
            w_pos: u(self.w_pos)?,
            w_ord: u(self.w_ord)?,
            a_pos: u(self.a_pos)?,
            a_ord: u(self.a_ord)?,
            net: u(self.net)?,
            gross: u(self.gross)?,
            buys: u(self.buys)?,
            sells: u(self.sells)?,
        })
    }
}

/// A line's scales and validity, with its contribution at `K*`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct LineCalc {
    /// The line has a position (it is in E1).
    held: bool,
    /// `set_terms` accepts the line (orders apart); false without a mark.
    valid: bool,
    /// Every order on the line passes `set_terms`'s order validation.
    orders_valid: bool,
    /// `K` of the line without the index: position only, and with orders.
    k_pos: u32,
    k_all: u32,
    /// An option's `lot + ms`: its floor scale is this plus the index's
    /// and the rates' scales.
    opt_base: Option<u32>,
    contrib: Contrib,
}

/// What computing a line gave.
enum Calc {
    /// The line at `K*`.
    Line(Box<LineCalc>),
    /// The line needs a larger `K*`.
    Grow(u32),
}

/// The values `set_terms` reads for a line, per set, with the largest
/// value and its largest scale over both grids, and their validity.
struct Values {
    option: bool,
    x: [Vec<Decimal>; 2],
    max: Decimal,
    x_scale: u32,
    valid: bool,
}

fn values<P: Prices>(
    env: &Env<'_, P>,
    spec: &Spec,
    id: InstrumentId,
    mark: Decimal,
) -> Option<Values> {
    let n = env.counts();
    if let InstrumentKind::Option { .. } = spec.kind {
        let Some(d) = env.dense.option(id) else {
            return Some(Values {
                option: true,
                x: [Vec::new(), Vec::new()],
                max: Decimal::ZERO,
                x_scale: 0,
                valid: false,
            });
        };
        return Some(Values {
            option: true,
            x: [d.im.clone(), d.mm.clone()],
            max: d.max,
            x_scale: d.max_scale,
            valid: mark >= Decimal::ZERO && d.complete && d.im.len() == n[0] && d.mm.len() == n[1],
        });
    }
    let vols = env.pm.vol_moves.len();
    let value = |x: &Decimal| Decimal::ONE.checked_add(*x)?.checked_mul(mark);
    let mut x = [Vec::new(), Vec::new()];
    for (set, grid) in [&env.pm.im_price_moves, &env.pm.mm_price_moves]
        .into_iter()
        .enumerate()
    {
        for m in grid {
            let v = value(m)?;
            for _ in 0..vols {
                x[set].push(v);
            }
        }
    }
    let (mut max, mut scale, mut valid) = (Decimal::ZERO, 0, mark > Decimal::ZERO);
    for m in env.pm.im_price_moves.iter().chain(&env.pm.mm_price_moves) {
        let v = value(m)?;
        valid &= v > Decimal::ZERO;
        max = max.max(v);
        scale = scale.max(v.scale());
    }
    Some(Values {
        option: false,
        x,
        max,
        x_scale: scale,
        valid,
    })
}

/// Line `id` of position `q` (lots) with `orders`, at mark `mark`, at
/// storage scale `k_star`. `None` on an overflow or an unknown spec.
#[expect(
    clippy::too_many_lines,
    reason = "one line's terms, as set_terms forms them"
)]
fn line_calc<P: Prices>(
    env: &Env<'_, P>,
    id: InstrumentId,
    q: i64,
    orders: &[OrderRec],
    mark: Option<Decimal>,
    k_star: u32,
) -> Option<Calc> {
    let spec = spec_of(env.ledger, id)?;
    let n = env.counts();
    let held = q != 0;
    let invalid = || LineCalc {
        held,
        valid: false,
        orders_valid: true,
        k_pos: 0,
        k_all: 0,
        opt_base: None,
        contrib: Contrib::zero(n),
    };
    let Some(mark) = mark else {
        return Some(Calc::Line(Box::new(invalid())));
    };
    let Some(v) = values(env, &spec, id, mark) else {
        // `set_terms` returns `None` on these values too.
        return Some(Calc::Line(Box::new(invalid())));
    };
    let contracts = Decimal::from(q).checked_mul(spec.lot)?;
    let ms = spec.contract_size.scale();
    let m = spec.contract_size.mantissa();
    let mut order_dec = Vec::with_capacity(orders.len());
    let mut orders_valid = true;
    // `set_terms`'s line scale: the largest of the position's and its
    // orders' contracts (a zero position's may be smaller).
    let mut lot = contracts.scale();
    for o in orders {
        let (c, lim) = decimals(o, &spec)?;
        let bad_limit = if v.option {
            lim < Decimal::ZERO
        } else {
            lim <= Decimal::ZERO
        };
        if c.is_zero() || bad_limit {
            orders_valid = false;
        }
        lot = lot.max(c.scale());
        order_dec.push((c, lim));
    }
    // E1 reads a held line at its position's own scale: the record keeps
    // one scale per line, so a held line whose orders differ is left to
    // today's path.
    if held && contracts.scale() != lot {
        orders_valid = false;
    }
    let valid = v.valid && spec.contract_size > Decimal::ZERO;
    let base = lot.checked_add(ms)?;
    let prices = v.x_scale.max(mark.scale());
    let mut k_pos = base.checked_add(prices)?;
    if !v.option {
        k_pos = k_pos.max(
            base.checked_add(mark.scale())?
                .checked_add(env.rate_scale())?,
        );
    }
    let mut k_all = k_pos;
    for (_, lim) in &order_dec {
        k_all = k_all.max(base.checked_add(prices.max(lim.scale()))?);
    }
    let line = |contrib| LineCalc {
        held,
        valid,
        orders_valid,
        k_pos,
        k_all,
        opt_base: v.option.then_some(base),
        contrib,
    };
    if !valid || !orders_valid {
        return Some(Calc::Line(Box::new(line(Contrib::zero(n)))));
    }
    if k_all > k_star {
        return Some(Calc::Grow(k_all));
    }
    let xs = k_star - base;
    let shift = pow10(xs)?;
    let qf = fixed(contracts, lot)?;
    let qm = qf.checked_mul(m)?;
    let x0 = fixed(mark, xs)?;
    let xm = fixed(v.max, xs)?;
    let full = v.option && contracts > Decimal::ZERO;
    let mut c = Contrib::zero(n);
    let mut x: [Vec<i128>; 2] = [Vec::new(), Vec::new()];
    for set in SETS {
        x[set] = v.x[set]
            .iter()
            .map(|d| fixed(*d, xs))
            .collect::<Option<_>>()?;
        for (p, xv) in c.p[set].iter_mut().zip(&x[set]) {
            *p = if full {
                qm.checked_mul(*xv)?.checked_neg()?
            } else {
                qm.checked_mul(x0.checked_sub(*xv)?)?
            };
        }
    }
    let mut sells = 0_i128;
    for (cd, lim) in &order_dec {
        let cq = fixed(*cd, lot)?;
        let cm = cq.checked_mul(m)?;
        let limf = fixed(*lim, xs)?;
        for set in SETS {
            for (acc, xv) in c.o[set].iter_mut().zip(&x[set]) {
                let t = cm.checked_mul(limf.checked_sub(*xv)?)?;
                if t > 0 {
                    *acc = acc.checked_add(t)?;
                }
            }
        }
        if cq < 0 {
            sells = sells.checked_add(cq)?;
        }
        let size = cm.checked_abs()?;
        if v.option {
            c.w_ord = c.w_ord.checked_add(size.checked_mul(shift)?)?;
            c.a_ord = c
                .a_ord
                .checked_add(size.checked_mul(xm.checked_add(limf)?)?)?;
        } else {
            let extra = x0.checked_mul(2)?;
            c.a_ord = c
                .a_ord
                .checked_add(size.checked_mul(xm.checked_add(limf)?.checked_add(extra)?)?)?;
            let notional = cq.checked_abs()?.checked_mul(m)?.checked_mul(x0)?;
            if cq > 0 {
                c.buys = c.buys.checked_add(notional)?;
            } else {
                c.sells = c.sells.checked_add(notional)?;
            }
        }
    }
    let size = qm.checked_abs()?;
    if v.option {
        let short_pos = qf.checked_neg()?.max(0);
        let short_all = qf.checked_add(sells)?.checked_neg()?.max(0);
        c.tau_pos = short_pos.checked_mul(m)?.checked_mul(shift)?;
        c.tau_all = short_all.checked_mul(m)?.checked_mul(shift)?;
        c.w_pos = size.checked_mul(shift)?;
        c.a_pos = size.checked_mul(xm.checked_add(x0)?)?;
    } else {
        let extra = x0.checked_mul(2)?;
        c.a_pos = size.checked_mul(xm.checked_add(x0)?.checked_add(extra)?)?;
        let notional = qm.checked_mul(x0)?;
        c.net = notional;
        c.gross = notional.checked_abs()?;
    }
    Some(Calc::Line(Box::new(line(c))))
}

/// A multiset of scales.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Scales(BTreeMap<u32, usize>);

impl Scales {
    fn add(&mut self, k: u32) {
        *self.0.entry(k).or_insert(0) += 1;
    }
    fn remove(&mut self, k: u32) {
        if let Some(n) = self.0.get_mut(&k) {
            *n -= 1;
            if *n == 0 {
                self.0.remove(&k);
            }
        }
    }
    fn max(&self) -> Option<u32> {
        self.0.keys().next_back().copied()
    }
}

/// The sums of an account's lines, with what each evaluation's domain and
/// `K` need.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Sums {
    contrib: Contrib,
    k_pos: Scales,
    k_all: Scales,
    opt_pos: Scales,
    opt_all: Scales,
    bad_pos: usize,
    bad_all: usize,
}

impl Sums {
    fn new(n: [usize; 2]) -> Self {
        Self {
            contrib: Contrib::zero(n),
            k_pos: Scales::default(),
            k_all: Scales::default(),
            opt_pos: Scales::default(),
            opt_all: Scales::default(),
            bad_pos: 0,
            bad_all: 0,
        }
    }

    /// Adds (`sign` 1) or takes out (`sign` -1) a line.
    fn apply(&mut self, l: &LineCalc, sign: i128) -> Option<()> {
        self.contrib.add(&l.contrib, sign)?;
        let bad = usize::from(!l.valid);
        let bad_orders = usize::from(!l.orders_valid);
        let edit = |s: &mut Scales, k: u32| {
            if sign > 0 {
                s.add(k);
            } else {
                s.remove(k);
            }
        };
        let count = |c: &mut usize, by: usize| {
            if sign > 0 {
                *c += by;
            } else {
                *c -= by;
            }
        };
        if l.held {
            edit(&mut self.k_pos, l.k_pos);
            if let Some(b) = l.opt_base {
                edit(&mut self.opt_pos, b);
            }
            count(&mut self.bad_pos, bad);
        }
        edit(&mut self.k_all, l.k_all);
        if let Some(b) = l.opt_base {
            edit(&mut self.opt_all, b);
        }
        count(&mut self.bad_all, bad + bad_orders);
        Some(())
    }
}

/// One account's figures: its lines' contributions and their sums at
/// `K*`, and `D` per group, kept current from the record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Figures {
    k_star: u32,
    lines: BTreeMap<InstrumentId, LineCalc>,
    stale: BTreeSet<InstrumentId>,
    sums: Sums,
    /// `D` per (instrument, buy) against the position held; `None` if
    /// `collateral_losses` failed.
    d: BTreeMap<(InstrumentId, bool), Option<Decimal>>,
}

/// How an evaluation differs from the record, on one instrument.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Change {
    /// The record as it is: E1 (positions only) and E2.
    None,
    /// The resting order `replacing` taken out, and the candidate `order`
    /// appended last (E4), or `fill` filled into the position (E3).
    Order {
        order: Option<OrderRec>,
        fill: Option<OrderRec>,
        replacing: Option<OrderId>,
    },
}

/// The line of `id` as the record has it: position, orders, mark.
fn record_line(rec: &AccountPm, id: InstrumentId) -> (i64, Vec<OrderRec>, Option<Decimal>) {
    let q = rec.position(id);
    let orders = rec.orders_on(id).map(|(_, o)| o).collect();
    (q, orders, rec.mark(id))
}

/// `D` of one (instrument, side) group against position `q`.
fn group_d(
    ledger: &Ledger,
    id: InstrumentId,
    q: i64,
    group: &[OrderRisk],
    prices: &impl Prices,
) -> Option<Decimal> {
    let held: BTreeMap<InstrumentId, i64> = if q == 0 {
        BTreeMap::new()
    } else {
        BTreeMap::from([(id, q)])
    };
    scenario_margin::collateral_losses(ledger, &held, group, prices)
        .ok()?
        .into_iter()
        .try_fold(Decimal::ZERO, |acc, d| {
            acc.checked_add(d.max(Decimal::ZERO))
        })
}

impl Figures {
    /// The figures of `rec` from scratch, at the smallest `K*` that holds
    /// every line. `None` when a line cannot be represented.
    pub(crate) fn build<P: Prices>(env: &Env<'_, P>, rec: &AccountPm) -> Option<Self> {
        let n = env.counts();
        let mut k_star = env.cash_scale();
        loop {
            let mut out = Self {
                k_star,
                lines: BTreeMap::new(),
                stale: BTreeSet::new(),
                sums: Sums::new(n),
                d: BTreeMap::new(),
            };
            let mut grow = None;
            for id in rec.line_ids() {
                let (q, orders, mark) = record_line(rec, id);
                match line_calc(env, id, q, &orders, mark, k_star)? {
                    Calc::Line(l) => {
                        out.sums.apply(&l, 1)?;
                        out.lines.insert(id, *l);
                    }
                    Calc::Grow(k) => grow = Some(grow.map_or(k, |g: u32| g.max(k))),
                }
                out.set_d(env, id, q, &orders);
            }
            match grow {
                None => return Some(out),
                Some(k) if k <= 28 => k_star = k,
                Some(_) => return None,
            }
        }
    }

    fn set_d<P: Prices>(
        &mut self,
        env: &Env<'_, P>,
        id: InstrumentId,
        q: i64,
        orders: &[OrderRec],
    ) {
        for buy in [true, false] {
            let group: Vec<OrderRisk> = orders
                .iter()
                .filter(|o| o.buy == buy)
                .map(|o| o.risk())
                .collect();
            if group.is_empty() {
                self.d.remove(&(id, buy));
            } else {
                self.d
                    .insert((id, buy), group_d(env.ledger, id, q, &group, env.prices));
            }
        }
    }

    /// Lines `ids` changed in the record.
    pub(crate) fn touch(&mut self, ids: impl IntoIterator<Item = InstrumentId>) {
        self.stale.extend(ids);
    }

    /// Recomputes the stale lines. `false` when the figures must be built
    /// anew (a line needs a larger `K*`, or an overflow); `rescaled` is set
    /// for the first.
    pub(crate) fn refresh<P: Prices>(
        &mut self,
        env: &Env<'_, P>,
        rec: &AccountPm,
        rescaled: &mut bool,
    ) -> bool {
        let stale = std::mem::take(&mut self.stale);
        for id in stale {
            if let Some(old) = self.lines.remove(&id)
                && self.sums.apply(&old, -1).is_none()
            {
                return false;
            }
            let (q, orders, mark) = record_line(rec, id);
            self.set_d(env, id, q, &orders);
            if q == 0 && orders.is_empty() {
                continue;
            }
            match line_calc(env, id, q, &orders, mark, self.k_star) {
                Some(Calc::Line(l)) => {
                    if self.sums.apply(&l, 1).is_none() {
                        return false;
                    }
                    self.lines.insert(id, *l);
                }
                Some(Calc::Grow(_)) => {
                    *rescaled = true;
                    return false;
                }
                None => return false,
            }
        }
        true
    }

    /// The `set` terms (0 `im`, 1 `mm`) of evaluation `change`, with the
    /// orders unless `positions_only` (E1). `None` outside the domain.
    #[expect(
        clippy::too_many_lines,
        reason = "one evaluation, as set_terms forms it"
    )]
    pub(crate) fn terms<P: Prices>(
        &self,
        env: &Env<'_, P>,
        rec: &AccountPm,
        set: usize,
        positions_only: bool,
        change: Change,
    ) -> Option<SetTerms> {
        if !env.rule_ok() || !self.stale.is_empty() {
            return None;
        }
        let n = env.counts();
        let mut sums = self.sums.clone();
        let mut kc = self.k_star;
        if let Change::Order {
            order,
            fill,
            replacing,
        } = change
        {
            let replaced = replacing.and_then(|r| rec.order(r).map(|o| (r, o)));
            if let Some(id) = order
                .or(fill)
                .map(|o| o.instrument)
                .or(replaced.map(|(_, o)| o.instrument))
            {
                let (mut q, _, mark) = record_line(rec, id);
                let mark = if rec.has_line(id) {
                    mark
                } else {
                    env.prices.mark(id)
                };
                if let Some(f) = fill {
                    let lots = i64::try_from(f.qty).ok()?;
                    q = if f.buy {
                        q.checked_add(lots)?
                    } else {
                        q.checked_sub(lots)?
                    };
                }
                let mut orders: Vec<OrderRec> = rec
                    .orders_on(id)
                    .filter(|(oid, _)| replaced.is_none_or(|(r, _)| r != *oid))
                    .map(|(_, o)| o)
                    .collect();
                if let Some(o) = order {
                    orders.push(o);
                }
                if let Some(old) = self.lines.get(&id) {
                    sums.apply(old, -1)?;
                }
                if q != 0 || !orders.is_empty() {
                    let l = match line_calc(env, id, q, &orders, mark, kc)? {
                        Calc::Line(l) => *l,
                        Calc::Grow(k) => {
                            if k > 28 {
                                return None;
                            }
                            sums.contrib = sums.contrib.up(kc, k)?;
                            kc = k;
                            match line_calc(env, id, q, &orders, mark, kc)? {
                                Calc::Line(l) => *l,
                                Calc::Grow(_) => return None,
                            }
                        }
                    };
                    sums.apply(&l, 1)?;
                }
            }
        }
        let (bad, scales, opts) = if positions_only {
            (sums.bad_pos, &sums.k_pos, &sums.opt_pos)
        } else {
            (sums.bad_all, &sums.k_all, &sums.opt_all)
        };
        if bad > 0 {
            return None;
        }
        let index = env.prices.index();
        let cash = env.cash_scale();
        let mut k = scales.max().unwrap_or(0).max(cash);
        if let Some(b) = opts.max() {
            if index <= Decimal::ZERO {
                return None;
            }
            k = k.max(
                b.checked_add(index.scale())?
                    .checked_add(env.rate_scale())?,
            );
        }
        if k > 28 {
            return None;
        }
        let c = &sums.contrib;
        let down = |v: i128| rescale(v, kc, k);
        // `v 10^(K - kc - extra)`, exact.
        let at_k = |v: i128, extra: u32| -> Option<i128> {
            let from = kc.checked_add(extra)?;
            rescale(v, from, k)
        };
        let (w, a_rest) = if positions_only {
            (c.w_pos, c.a_pos)
        } else {
            (c.w_pos.checked_add(c.w_ord)?, c.a_pos.checked_add(c.a_ord)?)
        };
        let bound =
            down(a_rest)?.checked_add(at_k(w.checked_mul(index.mantissa())?, index.scale())?)?;
        if bound >= LIMIT {
            return None;
        }
        let mut worst: Option<i128> = None;
        for s in 0..n[set] {
            let mut total = c.p[set][s];
            if !positions_only {
                total = total.checked_add(c.o[set][s])?;
            }
            if worst.is_none_or(|w| total > w) {
                worst = Some(total);
            }
        }
        let scenario_loss = down(worst?.max(0))?;
        let (short_rate, linear_rate) = env.rates(set);
        let tau = if positions_only { c.tau_pos } else { c.tau_all };
        let short_floor = if tau == 0 {
            0
        } else {
            at_k(
                tau.checked_mul(index.mantissa())?
                    .checked_mul(short_rate.mantissa())?,
                index.scale().checked_add(short_rate.scale())?,
            )?
        };
        let net = down(c.net)?;
        let mut gross = down(c.gross)?;
        let mut against = 0;
        if !positions_only {
            let (buys, sells) = (down(c.buys)?, down(c.sells)?);
            gross = gross.checked_add(buys)?.checked_add(sells)?;
            against = match net.signum() {
                -1 => buys,
                1 => sells,
                _ => 0,
            };
        }
        let spread = gross.checked_sub(net.checked_abs()?.checked_sub(against)?.max(0))?;
        let unit = pow10(linear_rate.scale())?;
        let v = spread.checked_mul(linear_rate.mantissa())?;
        // `set_terms`'s refusal, unreachable: every linear notional is
        // `q m mark.m 10^(K - lot - ms - mark.scale)`, and `K` holds the
        // linear floor term `lot + ms + mark.scale + rate_scale`, so the
        // spread is a multiple of `10^rate_scale`.
        debug_assert_eq!(v % unit, 0, "the linear floor is always divisible");
        if v % unit != 0 {
            return None;
        }
        let linear = v / unit;
        let total = scenario_loss
            .checked_add(short_floor)?
            .checked_add(linear)?;
        let unit = pow10(k.checked_sub(cash)?)?;
        let figure = total.checked_add(unit - 1)?.div_euclid(unit);
        let dec = |v: i128, scale: u32| Decimal::try_from_i128_with_scale(v, scale).ok();
        Some(SetTerms {
            scenario_loss: dec(scenario_loss, k)?,
            short_option_floor: dec(short_floor, k)?,
            linear_floor: dec(linear, k)?,
            figure: dec(figure, cash)?,
        })
    }

    /// `D` of evaluation `change`: the groups as kept, the changed
    /// instrument's recomputed. `None` where `collateral_losses` fails.
    pub(crate) fn d<P: Prices>(
        &self,
        env: &Env<'_, P>,
        rec: &AccountPm,
        change: Change,
    ) -> Option<Decimal> {
        if !self.stale.is_empty() {
            return None;
        }
        let mut groups = self.d.clone();
        if let Change::Order {
            order,
            fill,
            replacing,
        } = change
        {
            let replaced = replacing.and_then(|r| rec.order(r).map(|o| (r, o)));
            if let Some(id) = order
                .or(fill)
                .map(|o| o.instrument)
                .or(replaced.map(|(_, o)| o.instrument))
            {
                let mut q = rec.position(id);
                if let Some(f) = fill {
                    let lots = i64::try_from(f.qty).ok()?;
                    q = if f.buy {
                        q.checked_add(lots)?
                    } else {
                        q.checked_sub(lots)?
                    };
                }
                for buy in [true, false] {
                    let mut group: Vec<OrderRisk> = rec
                        .orders_on(id)
                        .filter(|(oid, o)| o.buy == buy && replaced.is_none_or(|(r, _)| r != *oid))
                        .map(|(_, o)| o.risk())
                        .collect();
                    if let Some(o) = order.filter(|o| o.buy == buy) {
                        group.push(o.risk());
                    }
                    if group.is_empty() {
                        groups.remove(&(id, buy));
                    } else {
                        groups.insert((id, buy), group_d(env.ledger, id, q, &group, env.prices));
                    }
                }
            }
        }
        groups
            .values()
            .try_fold(Decimal::ZERO, |acc, d| acc.checked_add((*d)?))
    }
}

/// The positions and orders evaluation `change` reads, from the record,
/// in the order `check_pm` hands them to the rule.
fn inputs(
    rec: &AccountPm,
    change: Change,
) -> Option<(BTreeMap<InstrumentId, i64>, Vec<OrderRisk>)> {
    let (mut positions, mut orders) = rec.inputs();
    if let Change::Order {
        order,
        fill,
        replacing,
    } = change
    {
        if let Some(r) = replacing.and_then(|r| rec.order(r).map(|o| (r, o))) {
            orders = rec
                .order_ids()
                .filter(|id| *id != r.0)
                .filter_map(|id| rec.order(id).map(OrderRec::risk))
                .collect();
        }
        if let Some(f) = fill {
            let lots = i64::try_from(f.qty).ok()?;
            let q = positions.entry(f.instrument).or_insert(0);
            *q = if f.buy {
                q.checked_add(lots)?
            } else {
                q.checked_sub(lots)?
            };
            positions.retain(|_, q| *q != 0);
        }
        if let Some(o) = order {
            orders.push(o.risk());
        }
    }
    Some((positions, orders))
}

static ANSWERED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static FALLBACKS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static OUTSIDE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The oracle's counts so far in this process (debug builds): evaluations
/// the record answered (each equal to today's), left to today's path while
/// today's fast path answered, and outside both fast paths.
#[must_use]
pub fn oracle_counts() -> (u64, u64, u64) {
    use std::sync::atomic::Ordering::Relaxed;
    (
        ANSWERED.load(Relaxed),
        FALLBACKS.load(Relaxed),
        OUTSIDE.load(Relaxed),
    )
}

/// What the oracle saw, for the tests and the remeasure.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OracleStats {
    /// Evaluations the record answered, each equal to today's.
    pub answered: u64,
    /// Evaluations the record left to today's path while today's fast
    /// path answered (an overflow at `K*`, or a scale the record keeps
    /// apart): allowed, counted.
    pub fallbacks: u64,
    /// Evaluations neither path answered fast.
    pub outside: u64,
}

/// The oracle of step 1b (debug builds): evaluation `change` from the
/// record equals today's `legs` and `set_terms`, term by term, for each set
/// it reads (both for E1, `im` otherwise), and so does `D` (not for E1).
///
/// # Panics
///
/// When the record answers and differs from today's path.
pub(crate) fn oracle<P: Prices>(
    env: &Env<'_, P>,
    figs: Option<&Figures>,
    rec: &AccountPm,
    account: AccountId,
    change: Change,
    positions_only: bool,
    stats: &mut OracleStats,
) {
    use crate::scenario_exact::{Set, set_terms};
    let Some((positions, orders)) = inputs(rec, change) else {
        return;
    };
    let orders: Vec<OrderRisk> = if positions_only { Vec::new() } else { orders };
    let today = |set: usize| -> Option<SetTerms> {
        let (lines, legs, pm_orders, order_line) =
            scenario_margin::legs(env.ledger, &positions, &orders, env.prices).ok()?;
        set_terms(
            if set == 0 {
                Set::Initial
            } else {
                Set::Maintenance
            },
            env.pm,
            &lines,
            &legs,
            &pm_orders,
            &order_line,
            env.dense,
            env.cash_scale(),
        )
    };
    let sets: &[usize] = if positions_only { &[0, 1] } else { &[0] };
    for &set in sets {
        let mine = figs.and_then(|f| f.terms(env, rec, set, positions_only, change));
        let theirs = today(set);
        match (mine, theirs) {
            (Some(m), t) => {
                assert_eq!(
                    Some(m),
                    t,
                    "account {account}, set {set}, {change:?}: the record's terms equal set_terms's"
                );
                stats.answered += 1;
                ANSWERED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            (None, Some(_)) => {
                stats.fallbacks += 1;
                FALLBACKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            (None, None) => {
                stats.outside += 1;
                OUTSIDE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }
    if !positions_only && let Some(d) = figs.and_then(|f| f.d(env, rec, change)) {
        let theirs =
            scenario_margin::collateral_losses(env.ledger, &positions, &orders, env.prices)
                .ok()
                .and_then(|v| {
                    v.into_iter().try_fold(Decimal::ZERO, |acc, d| {
                        acc.checked_add(d.max(Decimal::ZERO))
                    })
                });
        assert_eq!(
            Some(d),
            theirs,
            "account {account}, {change:?}: the record's D equals collateral_losses's"
        );
    }
}
