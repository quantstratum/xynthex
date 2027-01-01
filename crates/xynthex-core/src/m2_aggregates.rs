//! Admission aggregates under the M2 rule (ADR 0018, XM6-15): the per
//! account order index and the per line sums that let [`crate::risk::Gate`]
//! answer a pre-trade check without walking the account's resting orders.
//!
//! **The record.** Per account (`AccountM2`): the order index, per
//! instrument the account's resting orders in `OrderId` order; and per
//! line (an instrument with a resting order or a position of the account)
//! the terms of the full path's sums: `res` (the cash and maximum fee of
//! the line's resting cash-funded buys, step 2 of ADR 0018), `dv` (the
//! line's collateral change in `Ledger::pre_trade`'s fold, its fill cash
//! included) and `im` (the M2 initial margin of the line's filled
//! position), with `abs`, the bound of section 4. The account keeps
//! `RES`, `DV`, `IM` and `ABS`, the sums over its lines.
//!
//! **Updates.** The order table's and the ledger's positions journals
//! (`crate::dirty`) are drained at every evaluation site
//! (`LedgeredExchange::pm_sync`) and their keys are handed here
//! (`M2Records::note`): a write marks its line dirty. A mark write
//! increments one counter (`M2Records::mark_written`); the index is read
//! at the check and compared with the one the record last saw. A check
//! whose counters are current recomputes only its dirty lines; otherwise
//! it walks the account's lines once and recomputes those computed at
//! another mark or index (section 2).
//!
//! **Answers.** A check is answered from the record only when every line
//! answers (its terms computed without an error) and `ABS < 2^126` with the
//! order's own terms; then no partial sum of the full path leaves `i128`
//! and both give the same verdict (section 4). Every other case, the error
//! ones included, takes the full path, which stays the reference; in debug
//! builds every answer is compared with it, and the record's sums with a
//! record built from scratch (section 5).
//!
//! The record is a cache of exact integers: never recorded, never hashed.

use std::collections::{BTreeMap, BTreeSet};

use xynthex_types::{AccountId, Decimal, InstrumentId, InstrumentKind, Lots, OrderId, Ticks};

use crate::ledger::collateral::{AccountState, CollateralView, MarginParams, OrderRisk, Prices};
use crate::ledger::{Asset, Ledger, LedgerAccount, Side as LedgerSide};
use crate::orders::{NewOrder, OrderEntry, OrderTable, Side};
use crate::outputs::AdmissionReject;

/// `2^126`, the bound of ADR 0018 section 4.
const LIMIT: u128 = 1 << 126;

/// Counters of the record's answers (diagnostic only; no hash sees them).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct M2Stats {
    /// Checks answered from the record.
    pub answered: u64,
    /// Checks that took the full path with the record on (a line that
    /// does not answer, the bound, or an error).
    pub fallbacks: u64,
    /// Records built from scratch.
    pub builds: u64,
    /// Checks that found a mark or the index written since the record's
    /// last walk and took the full path, deferring the walk (counted apart
    /// from `fallbacks`).
    pub deferred: u64,
}

/// The terms of one line (ADR 0018 section 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Terms {
    res: i128,
    dv: i128,
    im: i128,
    /// The line's part of `ABS`, below `2^126`.
    abs: u128,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Not computed yet (the line is in the dirty set).
    Fresh,
    /// The terms, with the mark and index they were computed at.
    Ok(Terms, Option<Decimal>, Decimal),
    /// The line does not answer, at that mark and index.
    Bad(Option<Decimal>, Decimal),
}

/// What one resting order adds to the sums of its line under `xynthex-m2/2`:
/// a pure function of the order, the mark, the index and the class of its
/// line's buys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Part {
    side: Side,
    leaves: u64,
    class: Class,
    /// The fill cash.
    cash: i128,
    /// The maximum fee of a cash-funded buy; the loss against the mark of a
    /// margined order.
    extra: i128,
    /// Its part of `ABS`.
    abs: u128,
}

/// How an order is paid for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    /// A cash-funded buy ([`funded`]).
    Funded,
    /// An order that needs margin.
    Margined,
    /// A spot sale: it offers XYZ.
    Spot,
}

/// The sums over the priced orders of a line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Sums {
    res: i128,
    buys: i128,
    sells: i128,
    buy_loss: i128,
    sell_loss: i128,
    buy_cash: i128,
    /// The XYZ lots the spot sales offer.
    offered: i128,
    /// Margined orders with something left.
    active: usize,
    abs: u128,
}

impl Sums {
    /// With `p` added, or `None` if a sum leaves its type.
    fn with(&self, p: &Part) -> Option<Self> {
        self.fold(p, i128::checked_add, u128::checked_add, usize::checked_add)
    }

    /// Without `p`, which was added.
    fn without(&self, p: &Part) -> Option<Self> {
        self.fold(p, i128::checked_sub, u128::checked_sub, usize::checked_sub)
    }

    fn fold(
        &self,
        p: &Part,
        op: fn(i128, i128) -> Option<i128>,
        uop: fn(u128, u128) -> Option<u128>,
        count: fn(usize, usize) -> Option<usize>,
    ) -> Option<Self> {
        let mut s = *self;
        s.abs = uop(s.abs, p.abs)?;
        let leaves = i128::from(p.leaves);
        match (p.class, p.side) {
            (Class::Funded, _) => s.res = op(s.res, p.cash.checked_add(p.extra)?)?,
            (Class::Spot, _) => s.offered = op(s.offered, leaves)?,
            (Class::Margined, _) if p.leaves == 0 => {}
            (Class::Margined, Side::Buy) => {
                s.active = count(s.active, 1)?;
                s.buys = op(s.buys, leaves)?;
                s.buy_cash = op(s.buy_cash, p.cash)?;
                s.buy_loss = op(s.buy_loss, p.extra)?;
            }
            (Class::Margined, Side::Sell) => {
                s.active = count(s.active, 1)?;
                s.sells = op(s.sells, leaves)?;
                s.sell_loss = op(s.sell_loss, p.extra)?;
            }
        }
        Some(s)
    }
}

/// What the parts of a line were priced at: its mark, the index, and whether
/// its option buys are cash funded (`q >= 0`).
type PricedAt = (Option<Decimal>, Decimal, bool);

#[derive(Debug, Clone, PartialEq, Eq)]
struct Line {
    /// The resting orders, each with its part once priced
    /// (`xynthex-m2/2` only).
    orders: BTreeMap<OrderId, Option<Part>>,
    /// The orders written since the line was last priced.
    unpriced: Vec<OrderId>,
    /// The sums of the parts.
    sums: Sums,
    /// `None` while the parts are of no use: every order is priced again.
    at: Option<PricedAt>,
    state: State,
}

impl Default for Line {
    fn default() -> Self {
        Self {
            orders: BTreeMap::new(),
            unpriced: Vec::new(),
            sums: Sums::default(),
            at: None,
            state: State::Fresh,
        }
    }
}

/// What a check reads of the other resting orders of its line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Rest {
    /// The lots they sell, where the line is spot (read for it only).
    selling: u128,
    /// The lots of those that reduce the position, as `Gate::check` walks
    /// them: in `OrderId` order, each that fits in what is left of it.
    reducing: u64,
}

impl Rest {
    fn of(entries: &[OrderEntry], q: i64) -> Self {
        Self {
            selling: entries
                .iter()
                .filter(|e| e.side == Side::Sell)
                .map(|e| u128::from(e.leaves.0))
                .sum(),
            reducing: reducing(entries.iter().map(|e| (e.side, e.leaves.0)), q),
        }
    }
}

/// The lots of `orders` that reduce a position `q`.
fn reducing(orders: impl Iterator<Item = (Side, u64)>, q: i64) -> u64 {
    let opposite = match q.signum() {
        1 => Side::Sell,
        -1 => Side::Buy,
        _ => return 0,
    };
    let mut room = q.unsigned_abs();
    for (_, leaves) in orders.filter(|(side, _)| *side == opposite) {
        if leaves <= room {
            room -= leaves;
        }
        if room == 0 {
            break;
        }
    }
    q.unsigned_abs() - room
}

impl Line {
    /// What a check reads of the orders but `skip`, whose sums are `sums`.
    fn rest(&self, sums: &Sums, q: i64, skip: Option<OrderId>) -> Rest {
        let orders = self.orders.iter().filter(|(o, _)| Some(**o) != skip);
        Rest {
            selling: sums.offered.unsigned_abs(),
            reducing: reducing(orders.filter_map(|(_, p)| p.map(|p| (p.side, p.leaves))), q),
        }
    }

    fn insert(&mut self, id: OrderId) {
        self.remove(id);
        self.orders.insert(id, None);
        self.unpriced.push(id);
    }

    fn remove(&mut self, id: OrderId) {
        if let Some(Some(part)) = self.orders.remove(&id) {
            match self.sums.without(&part) {
                Some(sums) => self.sums = sums,
                None => self.at = None,
            }
        }
    }

    /// The sums over the line's orders in `table`, pricing only what was
    /// written since the last time at the same mark, index and class;
    /// `None` if an order has no price.
    fn price<P: Prices>(
        &mut self,
        env: &Env<'_, P>,
        table: &OrderTable,
        id: InstrumentId,
        kind: InstrumentKind,
        q: i64,
    ) -> Option<Sums> {
        let at = (env.prices.mark(id), env.prices.index(), q >= 0);
        let all = self.at != Some(at);
        if all {
            self.sums = Sums::default();
            self.unpriced = self.orders.keys().copied().collect();
        }
        self.at = None;
        for o in std::mem::take(&mut self.unpriced) {
            // One removed since, or written twice, is not priced again.
            let Some(slot) = self.orders.get_mut(&o).filter(|s| all || s.is_none()) else {
                continue;
            };
            let Some(e) = table.get(o) else {
                continue;
            };
            let part = part(env, id, kind, q, e.side, e.leaves.0, e.limit)?;
            self.sums = self.sums.with(&part)?;
            *slot = Some(part);
        }
        self.at = Some(at);
        Some(self.sums)
    }

    /// Drops every part: a line that does not answer is priced whole the
    /// next time.
    fn unprice(&mut self) {
        self.orders.values_mut().for_each(|p| *p = None);
        self.unpriced.clear();
        self.sums = Sums::default();
        self.at = None;
    }
}

/// One account's record.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct AccountM2 {
    lines: BTreeMap<InstrumentId, Line>,
    dirty: BTreeSet<InstrumentId>,
    res: i128,
    dv: i128,
    im: i128,
    /// `ABS` over the lines.
    abs: u128,
    /// True if a sum overflowed: the sums are then not read.
    stale: bool,
    bad: usize,
    marks_seen: u128,
    index: Option<Decimal>,
    /// The mark counter and index of a check that found the record stale
    /// and took the full path: the walk is deferred to the next check at
    /// the same counters (no write between them).
    pending: Option<(u128, Decimal)>,
}

/// A probe: the checked order as the full path folds it.
#[derive(Debug, Clone, Copy)]
struct Probe {
    side: Side,
    qty: u64,
    price: Ticks,
}

/// The inputs a line's terms read.
struct Env<'a, P: Prices> {
    ledger: &'a Ledger,
    prices: &'a P,
    margin: &'a MarginParams,
    v2: bool,
}

const fn ledger_side(side: Side) -> LedgerSide {
    match side {
        Side::Buy => LedgerSide::Buy,
        Side::Sell => LedgerSide::Sell,
    }
}

/// True if a buy of `side` on a line of `kind` with position `q` is cash
/// funded (`Gate::cash_funded`).
fn funded(kind: InstrumentKind, q: i64, side: Side) -> bool {
    side == Side::Buy
        && match kind {
            InstrumentKind::Spot => true,
            InstrumentKind::Option { .. } => q >= 0,
            _ => false,
        }
}

fn mag(v: i128) -> u128 {
    v.unsigned_abs()
}

/// The terms of `account`'s line `id` over `entries` (its resting orders,
/// in `OrderId` order) and `probe`, each computed by the calls of the full
/// path; `None` where one of them fails or a bound of section 4 is passed.
fn terms<P: Prices>(
    env: &Env<'_, P>,
    account: AccountId,
    id: InstrumentId,
    entries: &[OrderEntry],
    probe: Option<Probe>,
) -> Option<Terms> {
    if env.v2 {
        terms_v2(env, account, id, entries, probe)
    } else {
        terms_v1(env, account, id, entries, probe)
    }
}

fn terms_v1<P: Prices>(
    env: &Env<'_, P>,
    account: AccountId,
    id: InstrumentId,
    entries: &[OrderEntry],
    probe: Option<Probe>,
) -> Option<Terms> {
    let ledger = env.ledger;
    let kind = ledger.instrument_spec(id)?.spec().kind;
    let q = ledger.position(account, id).q;
    let index = env.prices.index();
    let margined = kind != InstrumentKind::Spot;
    let mut res = 0_i128;
    let mut cash_net = 0_i128;
    let mut abs = 0_u128;
    let mut new = i128::from(q);
    let mut size = u128::from(q.unsigned_abs());
    let mut in_copy = q != 0;
    let mut fold = |side: Side, qty: u64, price: Ticks, abs: &mut u128| -> Option<()> {
        in_copy = true;
        size = size.checked_add(u128::from(qty))?;
        match side {
            Side::Buy => new += i128::from(qty),
            Side::Sell => new -= i128::from(qty),
        }
        if margined {
            let cash = ledger.order_cash(id, price, Lots(qty)).ok()?;
            *abs = abs.saturating_add(mag(cash));
            cash_net = match side {
                Side::Buy => cash_net.checked_sub(cash)?,
                Side::Sell => cash_net.checked_add(cash)?,
            };
        }
        Some(())
    };
    for e in entries {
        if funded(kind, q, e.side) {
            let cash = ledger.order_cash(id, e.limit, e.leaves).ok()?;
            let fee = ledger.max_fee(id, e.limit, e.leaves, index).ok()?.get();
            abs = abs.saturating_add(mag(cash)).saturating_add(mag(fee));
            res = res.checked_add(cash.checked_add(fee)?)?;
        } else if margined {
            fold(e.side, e.leaves.0, e.limit, &mut abs)?;
        }
    }
    if let Some(p) = probe {
        fold(p.side, p.qty, p.price, &mut abs)?;
    }
    if size > u128::from(i64::MAX.unsigned_abs()) {
        return None;
    }
    let new = i64::try_from(new).ok()?;
    let mut dv = cash_net;
    if margined && new != q {
        let (old, now) = match kind {
            InstrumentKind::Option { .. } => (q.min(0), new.min(0)),
            _ => (q, new),
        };
        let mark = env.prices.mark(id)?;
        let vn = ledger.value(id, now, mark).ok()?;
        let vo = ledger.value(id, old, mark).ok()?;
        abs = abs.saturating_add(mag(vn)).saturating_add(mag(vo));
        dv = dv.checked_add(vn.checked_sub(vo)?)?;
    }
    let (im, mm) = if in_copy {
        ledger
            .position_margin(id, new, env.prices, env.margin)
            .ok()?
    } else {
        (0, 0)
    };
    abs = abs.saturating_add(mag(im)).saturating_add(mag(mm));
    (abs < LIMIT).then_some(Terms { res, dv, im, abs })
}

/// The part of an order of `leaves` lots at `limit` on line `id` of a
/// position `q`, each figure from the call the full path makes.
fn part<P: Prices>(
    env: &Env<'_, P>,
    id: InstrumentId,
    kind: InstrumentKind,
    q: i64,
    side: Side,
    leaves: u64,
    limit: Ticks,
) -> Option<Part> {
    let ledger = env.ledger;
    let (class, cash, extra, abs) = if funded(kind, q, side) {
        let cash = ledger.order_cash(id, limit, Lots(leaves)).ok()?;
        let fee = ledger
            .max_fee(id, limit, Lots(leaves), env.prices.index())
            .ok()?
            .get();
        (Class::Funded, cash, fee, mag(cash).checked_add(mag(fee))?)
    } else if kind == InstrumentKind::Spot {
        (Class::Spot, 0, 0, 0)
    } else if leaves == 0 {
        (Class::Margined, 0, 0, 0)
    } else {
        let cash = ledger.order_cash(id, limit, Lots(leaves)).ok()?;
        let mark = env.prices.mark(id)?;
        let value = ledger.value(id, i64::try_from(leaves).ok()?, mark).ok()?;
        let loss = match side {
            Side::Buy => cash.checked_sub(value)?,
            Side::Sell => value.checked_sub(cash)?,
        }
        .max(0);
        let abs = mag(cash).checked_add(mag(value))?.checked_add(mag(loss))?;
        (Class::Margined, cash, loss, abs)
    };
    Some(Part {
        side,
        leaves,
        class,
        cash,
        extra,
        abs,
    })
}

/// The `xynthex-m2/2` line terms matching [`Ledger::pre_trade_figures_v2`]:
/// `im` is the maximum over `q`, `q + buys`, and `q - sells`, and `dv` is
/// the negated sum of per-order mark-to-limit losses (with short-option
/// flip bound), never netted between opposite sides.
fn terms_v2<P: Prices>(
    env: &Env<'_, P>,
    account: AccountId,
    id: InstrumentId,
    entries: &[OrderEntry],
    probe: Option<Probe>,
) -> Option<Terms> {
    let ledger = env.ledger;
    let kind = ledger.instrument_spec(id)?.spec().kind;
    let q = ledger.position(account, id).q;
    let index = env.prices.index();
    let margined = kind != InstrumentKind::Spot;
    let mut res = 0_i128;
    let mut abs = 0_u128;
    let mut buys = 0_i128;
    let mut sells = 0_i128;
    let mut buy_loss = 0_i128;
    let mut sell_loss = 0_i128;
    let mut buy_cash_sum = 0_i128;
    let mut has_active_order = false;
    let mut fold = |side: Side, qty: u64, price: Ticks, abs: &mut u128| -> Option<()> {
        if !margined || qty == 0 {
            return Some(());
        }
        has_active_order = true;
        let qty_i64 = i64::try_from(qty).ok()?;
        let cash = ledger.order_cash(id, price, Lots(qty)).ok()?;
        let mark = env.prices.mark(id)?;
        let v = ledger.value(id, qty_i64, mark).ok()?;
        *abs = abs.saturating_add(mag(cash)).saturating_add(mag(v));
        match side {
            Side::Buy => {
                buys = buys.checked_add(i128::from(qty))?;
                buy_cash_sum = buy_cash_sum.checked_add(cash)?;
                let d = cash.checked_sub(v)?.max(0);
                *abs = abs.saturating_add(mag(d));
                buy_loss = buy_loss.checked_add(d)?;
            }
            Side::Sell => {
                sells = sells.checked_add(i128::from(qty))?;
                let d = v.checked_sub(cash)?.max(0);
                *abs = abs.saturating_add(mag(d));
                sell_loss = sell_loss.checked_add(d)?;
            }
        }
        Some(())
    };
    for e in entries {
        if funded(kind, q, e.side) {
            let cash = ledger.order_cash(id, e.limit, e.leaves).ok()?;
            let fee = ledger.max_fee(id, e.limit, e.leaves, index).ok()?.get();
            abs = abs.saturating_add(mag(cash)).saturating_add(mag(fee));
            res = res.checked_add(cash.checked_add(fee)?)?;
        } else if margined {
            fold(e.side, e.leaves.0, e.limit, &mut abs)?;
        }
    }
    if let Some(p) = probe {
        fold(p.side, p.qty, p.price, &mut abs)?;
    }
    let sums = Sums {
        res,
        buys,
        sells,
        buy_loss,
        sell_loss,
        buy_cash: buy_cash_sum,
        offered: 0,
        active: usize::from(has_active_order),
        abs,
    };
    terms_of(env, id, kind, q, &sums)
}

/// The `xynthex-m2/2` terms of a line of position `q` from the sums over
/// its orders.
fn terms_of<P: Prices>(
    env: &Env<'_, P>,
    id: InstrumentId,
    kind: InstrumentKind,
    q: i64,
    sums: &Sums,
) -> Option<Terms> {
    let ledger = env.ledger;
    let Sums {
        res,
        buys,
        sells,
        mut buy_loss,
        sell_loss,
        buy_cash: buy_cash_sum,
        active,
        mut abs,
        ..
    } = *sums;
    let has_active_order = active > 0;
    if kind == InstrumentKind::Spot {
        return (abs < LIMIT).then_some(Terms {
            res,
            dv: 0,
            im: 0,
            abs,
        });
    }
    if matches!(kind, InstrumentKind::Option { .. }) && q < 0 && buys > i128::from(q.unsigned_abs())
    {
        let mark = env.prices.mark(id)?;
        let abs_q = i64::try_from(q.unsigned_abs()).ok()?;
        let short_val = ledger.value(id, abs_q, mark).ok()?;
        let flip_loss = buy_cash_sum.checked_sub(short_val)?.max(0);
        abs = abs
            .saturating_add(mag(buy_cash_sum))
            .saturating_add(mag(short_val))
            .saturating_add(mag(flip_loss));
        buy_loss = buy_loss.max(flip_loss);
    }
    let line_loss = buy_loss.checked_add(sell_loss)?;
    abs = abs.saturating_add(mag(line_loss));
    let dv = line_loss.checked_neg()?;

    let q_buy = i64::try_from(i128::from(q).checked_add(buys)?).ok()?;
    let q_sell = i64::try_from(i128::from(q).checked_sub(sells)?).ok()?;
    let im = if q != 0 || has_active_order {
        let (im_cur, mm_cur) = ledger.position_margin(id, q, env.prices, env.margin).ok()?;
        abs = abs.saturating_add(mag(im_cur)).saturating_add(mag(mm_cur));
        let (im_buy, mm_buy) = if buys > 0 {
            let (im_b, mm_b) = ledger
                .position_margin(id, q_buy, env.prices, env.margin)
                .ok()?;
            abs = abs.saturating_add(mag(im_b)).saturating_add(mag(mm_b));
            (im_b, mm_b)
        } else {
            (im_cur, mm_cur)
        };
        let (im_sell, mm_sell) = if sells > 0 {
            let (im_s, mm_s) = ledger
                .position_margin(id, q_sell, env.prices, env.margin)
                .ok()?;
            abs = abs.saturating_add(mag(im_s)).saturating_add(mag(mm_s));
            (im_s, mm_s)
        } else {
            (im_cur, mm_cur)
        };
        let _ = (mm_buy, mm_sell);
        im_cur.max(im_buy).max(im_sell)
    } else {
        0
    };
    (abs < LIMIT).then_some(Terms { res, dv, im, abs })
}

impl AccountM2 {
    /// Adds `t` to the sums; an overflow leaves them stale, to be summed
    /// again from the lines (`resum`).
    fn add(&mut self, t: Terms) {
        self.fold(t, i128::checked_add, u128::checked_add);
    }

    fn sub(&mut self, t: Terms) {
        self.fold(t, i128::checked_sub, u128::checked_sub);
    }

    fn fold(
        &mut self,
        t: Terms,
        op: fn(i128, i128) -> Option<i128>,
        uop: fn(u128, u128) -> Option<u128>,
    ) {
        if self.stale {
            return;
        }
        match (
            op(self.res, t.res),
            op(self.dv, t.dv),
            op(self.im, t.im),
            uop(self.abs, t.abs),
        ) {
            (Some(res), Some(dv), Some(im), Some(abs)) => {
                (self.res, self.dv, self.im, self.abs) = (res, dv, im, abs);
            }
            _ => self.stale = true,
        }
    }

    /// The sums again from the lines, after an overflow; they stay stale if
    /// the total itself overflows.
    fn resum(&mut self) {
        if !self.stale {
            return;
        }
        (self.res, self.dv, self.im, self.abs, self.stale) = (0, 0, 0, 0, false);
        let terms: Vec<Terms> = self
            .lines
            .values()
            .filter_map(|l| match l.state {
                State::Ok(t, ..) => Some(t),
                _ => None,
            })
            .collect();
        for t in terms {
            self.add(t);
        }
    }

    /// `ABS`, if the sums are not stale.
    const fn abs(&self) -> Option<u128> {
        if self.stale { None } else { Some(self.abs) }
    }

    /// The line's resting orders from the table, in `OrderId` order,
    /// without `skip`.
    fn entries(
        &self,
        table: &OrderTable,
        id: InstrumentId,
        skip: Option<OrderId>,
    ) -> Vec<OrderEntry> {
        self.lines.get(&id).map_or_else(Vec::new, |line| {
            line.orders
                .keys()
                .filter(|o| Some(**o) != skip)
                .filter_map(|o| table.get(*o).copied())
                .collect()
        })
    }

    /// Recomputes line `id` (or drops it if it has no order and no
    /// position).
    fn recompute<P: Prices>(
        &mut self,
        env: &Env<'_, P>,
        table: &OrderTable,
        account: AccountId,
        id: InstrumentId,
    ) {
        let Some((state, no_orders)) = self.lines.get(&id).map(|l| (l.state, l.orders.is_empty()))
        else {
            return;
        };
        match state {
            State::Ok(t, ..) => self.sub(t),
            State::Bad(..) => self.bad -= 1,
            State::Fresh => {}
        }
        let empty = no_orders && env.ledger.position(account, id).q == 0;
        if empty {
            self.lines.remove(&id);
            return;
        }
        let (mark, index) = (env.prices.mark(id), env.prices.index());
        let found = if env.v2 {
            self.priced(env, table, account, id)
        } else {
            if let Some(line) = self.lines.get_mut(&id) {
                line.unpriced.clear();
            }
            terms_v1(env, account, id, &self.entries(table, id, None), None)
        };
        let state = match found {
            Some(t) => {
                self.add(t);
                State::Ok(t, mark, index)
            }
            None => {
                self.bad += 1;
                State::Bad(mark, index)
            }
        };
        if let Some(line) = self.lines.get_mut(&id) {
            line.state = state;
        }
    }

    /// Line `id`'s `xynthex-m2/2` terms from the sums of its parts.
    fn priced<P: Prices>(
        &mut self,
        env: &Env<'_, P>,
        table: &OrderTable,
        account: AccountId,
        id: InstrumentId,
    ) -> Option<Terms> {
        let kind = env.ledger.instrument_spec(id)?.spec().kind;
        let q = env.ledger.position(account, id).q;
        let line = self.lines.get_mut(&id)?;
        let found = line
            .price(env, table, id, kind, q)
            .and_then(|sums| terms_of(env, id, kind, q, &sums));
        if found.is_none() {
            line.unprice();
        }
        found
    }

    /// The same sums read whole from the table and the ledger, each line by
    /// its walk: the reference of the property tests.
    fn walked<P: Prices>(
        env: &Env<'_, P>,
        table: &OrderTable,
        account: AccountId,
    ) -> Option<(i128, i128, i128)> {
        let mut lines: BTreeMap<InstrumentId, Vec<OrderEntry>> = BTreeMap::new();
        for e in table.iter().filter(|e| e.account == account) {
            lines.entry(e.instrument).or_default().push(*e);
        }
        for ((a, id), p) in env.ledger.positions() {
            if *a == account && p.q != 0 {
                lines.entry(*id).or_default();
            }
        }
        let mut sums = (0_i128, 0_i128, 0_i128);
        for (id, entries) in &lines {
            let t = terms(env, account, *id, entries, None)?;
            sums = (
                sums.0.checked_add(t.res)?,
                sums.1.checked_add(t.dv)?,
                sums.2.checked_add(t.im)?,
            );
        }
        Some(sums)
    }

    /// Recomputes the dirty lines, and, if a mark or the index was written
    /// since the last sync, every line computed at another mark or index.
    fn refresh<P: Prices>(
        &mut self,
        env: &Env<'_, P>,
        table: &OrderTable,
        account: AccountId,
        mark_writes: u128,
    ) {
        let index = env.prices.index();
        if self.marks_seen != mark_writes || self.index != Some(index) {
            for (id, line) in &self.lines {
                let at = match line.state {
                    State::Ok(_, m, i) | State::Bad(m, i) => Some((m, i)),
                    State::Fresh => None,
                };
                let stale = at != Some((env.prices.mark(*id), index))
                    || matches!(line.state, State::Bad(..));
                if stale {
                    self.dirty.insert(*id);
                }
            }
            self.marks_seen = mark_writes;
            self.index = Some(index);
        }
        for id in std::mem::take(&mut self.dirty) {
            self.recompute(env, table, account, id);
        }
        self.resum();
    }
}

/// The records of the accounts admission has checked under M2.
#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct M2Records {
    /// Whether checks read the records (the venue turns it on: it reports
    /// its mark writes, [`M2Records::mark_written`]).
    on: bool,
    /// Whether the records compute `xynthex-m2/2` (`true`) or `xynthex-m2/1` (`false`).
    v2: bool,
    accounts: BTreeMap<AccountId, AccountM2>,
    /// The account and instrument of every order in a record's index.
    owners: BTreeMap<OrderId, (AccountId, InstrumentId)>,
    mark_writes: u128,
    pub(crate) stats: M2Stats,
}

/// A cache, not state: `Gate`'s `Debug` shows its size only.
impl std::fmt::Debug for M2Records {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("M2Records")
            .field("on", &self.on)
            .field("accounts", &self.accounts.len())
            .finish_non_exhaustive()
    }
}

/// The verdict of a check, as the full path gives it.
pub(crate) type Verdict = Result<(), AdmissionReject>;

impl M2Records {
    /// No record, off.
    pub(crate) const fn new() -> Self {
        Self {
            on: false,
            v2: false,
            accounts: BTreeMap::new(),
            owners: BTreeMap::new(),
            mark_writes: 0,
            stats: M2Stats {
                answered: 0,
                fallbacks: 0,
                builds: 0,
                deferred: 0,
            },
        }
    }

    /// Turns the records on or off; either way they are dropped.
    pub(crate) fn set_on(&mut self, on: bool) {
        *self = Self {
            on,
            v2: self.v2,
            stats: self.stats,
            ..Self::new()
        };
    }

    /// Switches between `xynthex-m2/1` and `xynthex-m2/2`, dropping cached
    /// per-account terms when the rule changes.
    pub(crate) fn set_v2(&mut self, v2: bool) {
        if self.v2 != v2 {
            *self = Self {
                on: self.on,
                v2,
                stats: self.stats,
                ..Self::new()
            };
        }
    }

    pub(crate) const fn is_on(&self) -> bool {
        self.on
    }

    /// A published mark was written (or removed).
    pub(crate) const fn mark_written(&mut self) {
        self.mark_writes += 1;
    }

    /// The keys the stores' journals hand over at a sync.
    pub(crate) fn note(
        &mut self,
        table: &OrderTable,
        positions: &BTreeSet<(AccountId, InstrumentId)>,
        orders: &BTreeSet<OrderId>,
    ) {
        if self.accounts.is_empty() {
            return;
        }
        for (account, id) in positions {
            if let Some(rec) = self.accounts.get_mut(account) {
                rec.lines.entry(*id).or_default();
                rec.dirty.insert(*id);
            }
        }
        for id in orders {
            if let Some((account, instrument)) = self.owners.remove(id)
                && let Some(rec) = self.accounts.get_mut(&account)
            {
                if let Some(line) = rec.lines.get_mut(&instrument) {
                    line.remove(*id);
                }
                rec.dirty.insert(instrument);
            }
            if let Some(e) = table.get(*id)
                && let Some(rec) = self.accounts.get_mut(&e.account)
            {
                rec.lines.entry(e.instrument).or_default().insert(*id);
                rec.dirty.insert(e.instrument);
                self.owners.insert(*id, (e.account, e.instrument));
            }
        }
    }

    /// `account`'s record built from the table and the ledger.
    fn build<P: Prices>(
        env: &Env<'_, P>,
        table: &OrderTable,
        account: AccountId,
        mark_writes: u128,
    ) -> (AccountM2, Vec<(OrderId, InstrumentId)>) {
        let mut rec = AccountM2::default();
        let mut owned = Vec::new();
        for e in table.of_account(account) {
            rec.lines.entry(e.instrument).or_default().insert(e.id);
            owned.push((e.id, e.instrument));
        }
        for ((a, id), p) in env.ledger.positions() {
            if *a == account && p.q != 0 {
                rec.lines.entry(*id).or_default();
            }
        }
        rec.dirty = rec.lines.keys().copied().collect();
        rec.marks_seen = mark_writes;
        rec.index = Some(env.prices.index());
        rec.refresh(env, table, account, mark_writes);
        (rec, owned)
    }

    /// The verdict on `order` from `account`'s record, or `None` where the
    /// record does not answer (the full path then gives it). `loss_at` is
    /// the price a risk-reducing order's loss is tested at, under a rule
    /// that tests it (QA N32).
    #[expect(clippy::too_many_arguments, reason = "the check's inputs")]
    pub(crate) fn answer<P: Prices>(
        &mut self,
        ledger: &Ledger,
        table: &OrderTable,
        order: &NewOrder,
        limit: Ticks,
        loss_at: Option<Ticks>,
        replacing: Option<OrderEntry>,
        prices: &P,
        margin: &MarginParams,
        view: &CollateralView,
    ) -> Option<Verdict> {
        if !self.on {
            return None;
        }
        let env = Env {
            ledger,
            prices,
            margin,
            v2: self.v2,
        };
        let account = order.account;
        let mark_writes = self.mark_writes;
        if !self.accounts.contains_key(&account) {
            let (rec, owned) = Self::build(&env, table, account, mark_writes);
            for (id, instrument) in owned {
                self.owners.insert(id, (account, instrument));
            }
            self.accounts.insert(account, rec);
            self.stats.builds += 1;
        }
        let rec = self.accounts.get_mut(&account)?;
        // A walk after a mark or index write costs about one full path, so
        // it is done only at the second check at the same counters: a
        // check right after a write takes the full path, and no check
        // costs more than the full path plus the dirty lines.
        let index = prices.index();
        let current = (mark_writes, index);
        let stale = rec.marks_seen != mark_writes || rec.index != Some(index);
        if stale && rec.pending != Some(current) {
            rec.pending = Some(current);
            self.stats.deferred += 1;
            return None;
        }
        rec.pending = None;
        rec.refresh(&env, table, account, mark_writes);
        if cfg!(debug_assertions) {
            let (fresh, _) = Self::build(&env, table, account, mark_writes);
            assert_eq!(
                (
                    rec.res, rec.dv, rec.im, rec.abs, rec.stale, rec.bad, &rec.lines
                ),
                (
                    fresh.res,
                    fresh.dv,
                    fresh.im,
                    fresh.abs,
                    fresh.stale,
                    fresh.bad,
                    &fresh.lines
                ),
                "the M2 record of {account:?} differs from the full recomputation"
            );
        }
        let verdict = Self::verdict(&env, rec, table, order, limit, loss_at, replacing, view);
        if verdict.is_some() {
            self.stats.answered += 1;
        } else {
            self.stats.fallbacks += 1;
        }
        verdict
    }

    /// `account`'s `(RES, DV, IM)` from the record, synced now (built if it
    /// has none), and from a record built from scratch: the hook of the
    /// property test, which compares them in release builds too. `None`
    /// with the records off or where the sums do not answer.
    pub(crate) fn sums<P: Prices>(
        &mut self,
        ledger: &Ledger,
        table: &OrderTable,
        account: AccountId,
        prices: &P,
        margin: &MarginParams,
    ) -> Option<[(i128, i128, i128); 2]> {
        if !self.on {
            return None;
        }
        let env = Env {
            ledger,
            prices,
            margin,
            v2: self.v2,
        };
        let mark_writes = self.mark_writes;
        if !self.accounts.contains_key(&account) {
            let (rec, owned) = Self::build(&env, table, account, mark_writes);
            for (id, instrument) in owned {
                self.owners.insert(id, (account, instrument));
            }
            self.accounts.insert(account, rec);
        }
        let rec = self.accounts.get_mut(&account)?;
        rec.pending = None;
        rec.refresh(&env, table, account, mark_writes);
        let record = (rec.bad == 0 && !rec.stale).then_some((rec.res, rec.dv, rec.im));
        Some([record?, AccountM2::walked(&env, table, account)?])
    }

    /// The full path of `Gate::check` under M2, from the record.
    #[expect(clippy::too_many_arguments, reason = "the check's inputs")]
    fn verdict<P: Prices>(
        env: &Env<'_, P>,
        rec: &AccountM2,
        table: &OrderTable,
        order: &NewOrder,
        limit: Ticks,
        loss_at: Option<Ticks>,
        replacing: Option<OrderEntry>,
        view: &CollateralView,
    ) -> Option<Verdict> {
        if rec.bad > 0 {
            return None;
        }
        let ledger = env.ledger;
        let account = order.account;
        let id = order.instrument;
        let kind = ledger.instrument_spec(id)?.spec().kind;
        let index = env.prices.index();
        let q = ledger.position(account, id).q;
        let is_funded = funded(kind, q, order.side);
        let skip = replacing.map(|r| r.id);
        let line = rec.lines.get(&id);
        let stored = match line.map(|l| l.state) {
            Some(State::Ok(t, ..)) => t,
            None => Terms {
                res: 0,
                dv: 0,
                im: 0,
                abs: 0,
            },
            Some(_) => return None,
        };
        // The line without the replaced order, and with the order folded in
        // as `pre_trade` folds it (a zero-size probe if it is cash funded).
        let spot_sell = kind == InstrumentKind::Spot && !is_funded;
        let probe = Probe {
            side: order.side,
            qty: if is_funded { 0 } else { order.qty.0 },
            price: limit,
        };
        let (without, with, rest) = if env.v2 {
            let none = Line::default();
            let line = line.unwrap_or(&none);
            let replaced = skip.and_then(|o| line.orders.get(&o).copied().flatten());
            let sums = match &replaced {
                Some(part) => line.sums.without(part)?,
                None => line.sums,
            };
            let without = match replaced {
                Some(_) => terms_of(env, id, kind, q, &sums)?,
                None => stored,
            };
            let with = if probe.qty == 0 || spot_sell {
                without
            } else {
                let part = part(env, id, kind, q, probe.side, probe.qty, probe.price)?;
                terms_of(env, id, kind, q, &sums.with(&part)?)?
            };
            if cfg!(debug_assertions) {
                let entries = rec.entries(table, id, skip);
                let walk = |p| terms(env, account, id, &entries, p);
                assert_eq!(Some(without), walk(None), "the line without the order");
                if !spot_sell {
                    assert_eq!(Some(with), walk(Some(probe)), "the line with the order");
                }
                let (whole, rest) = (Rest::of(&entries, q), line.rest(&sums, q, skip));
                if kind == InstrumentKind::Spot {
                    assert_eq!(whole.selling, rest.selling, "the lots for sale");
                } else {
                    assert_eq!(whole.reducing, rest.reducing, "the lots that reduce");
                }
            }
            (without, with, line.rest(&sums, q, skip))
        } else {
            let entries = rec.entries(table, id, skip);
            let without = terms(env, account, id, &entries, None)?;
            let with = if spot_sell {
                without
            } else {
                terms(env, account, id, &entries, Some(probe))?
            };
            (without, with, Rest::of(&entries, q))
        };
        let cash = ledger.order_cash(id, limit, order.qty).ok()?;
        let max_fee = ledger.max_fee(id, limit, order.qty, index).ok()?.get();
        // Section 4: `ABS` with the order's own line as the check forms it.
        let bound = rec
            .abs()?
            .checked_sub(stored.abs)?
            .checked_add(without.abs.max(with.abs))?
            .checked_add(mag(view.collateral))?
            .checked_add(mag(cash))?
            .checked_add(mag(max_fee).saturating_mul(2))?;
        if bound >= LIMIT {
            return None;
        }
        let mut reserved = rec.res - stored.res + without.res;
        if is_funded {
            if view.state != AccountState::Healthy {
                return Some(Err(AdmissionReject::ReduceOnly));
            }
            let spend = reserved + cash + max_fee;
            if view.cash_usdc < spend {
                return Some(Err(AdmissionReject::InsufficientCollateral));
            }
            reserved = spend;
        }
        if spot_sell {
            let xyz = ledger
                .balance(LedgerAccount::Participant(account), Asset::Base)
                .ok()?;
            let selling = rest.selling;
            if selling > u128::from(u64::MAX) {
                return None;
            }
            let total = i128::try_from(selling).ok()? + i128::from(order.qty.0);
            return Some(if xyz >= total {
                Ok(())
            } else {
                Err(AdmissionReject::InsufficientCollateral)
            });
        }
        let risk = OrderRisk {
            instrument: id,
            side: ledger_side(order.side),
            qty: if is_funded { 0 } else { order.qty.0 },
            price: limit,
        };
        let fee = if is_funded { 0 } else { max_fee };
        if ledger
            .is_risk_reducing(account, &risk, rest.reducing)
            .ok()?
        {
            let Some(price) = loss_at else {
                return Some(Ok(()));
            };
            let loss = ledger
                .order_loss(&OrderRisk { price, ..risk }, env.prices)
                .ok()?;
            if loss == 0 {
                return Some(Ok(()));
            }
            // Enough for `Gate::check_loss`, whose budget is at least the
            // collateral and which counts at most `reserved` for the
            // cash-funded buys and at most `-DV` for the rest. An order
            // that does not fit here takes the full path, which clips.
            let fee = ledger.max_fee(id, price, order.qty, index).ok()?.get();
            let left = view
                .collateral
                .checked_sub(reserved)?
                .checked_add(rec.dv - stored.dv + without.dv)?
                .checked_sub(loss)?
                .checked_sub(fee)?;
            return (left >= 0).then_some(Ok(()));
        }
        if view.state != AccountState::Healthy {
            return Some(Err(AdmissionReject::ReduceOnly));
        }
        let collateral = view.collateral - reserved + (rec.dv - stored.dv + with.dv);
        let im = rec.im - stored.im + with.im;
        Some(if collateral - fee >= im {
            Ok(())
        } else {
            Err(AdmissionReject::InsufficientCollateral)
        })
    }
}
