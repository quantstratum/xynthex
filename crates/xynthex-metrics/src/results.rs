//! The results file `results.xr` (DES-REGISTRY section 3.3): framed
//! `xenc/1`, exact `Decimal`, a header naming the metric schema version and
//! the crate version; `results_hash` is BLAKE3 over its frames.
//!
//! Every frame is `u32` length, `u16` kind, payload, `u32` CRC32C, as a tape
//! frame (CORE 10.1). Frame kinds: 1 the header, 2 one account, 3 the
//! parity report of one option chain, with its expiry (schema 2). Nothing in it is agent state: the parity executions per
//! strike are an agent's records and are not stored (the gate takes them
//! apart), so `results.xr` recomputed from a replay is byte equal. Every
//! metric is stored twice: its exact value, and the reported value rounded
//! half to even to 6 decimals (DES-METRICS 2). The layout is DES-METRICS
//! section 10.

use market_maker_rs::backtest::evaluation::{
    LaneAttribution, LaneQualityReport, LaneRole, OrderStats, SideQuality,
};
use rust_decimal::RoundingStrategy;
use xynthex_tape::frame::put_frame;
use xynthex_tape::frame::{FrameReader, Next};
use xynthex_types::xenc::{Decode, Decoder, Encode};
use xynthex_types::{AccountId, Decimal, InstrumentId, SimTime};

use crate::MetricsError;
use crate::parity::{ChainReport, ParityReport};
use crate::pnl::{AccountResult, GroupQuality, LaneResult, PnlReport, side_of};

/// The metric schema version.
pub const SCHEMA_VERSION: u16 = 2;

/// The results file of a run, and its hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultsFile {
    /// The file's bytes.
    pub bytes: Vec<u8>,
    /// BLAKE3 of `bytes`.
    pub hash: [u8; 32],
}

struct W(Vec<u8>);

type R = Result<(), MetricsError>;

impl W {
    fn put<T: Encode + ?Sized>(&mut self, v: &T) -> R {
        v.encode(&mut self.0)?;
        Ok(())
    }
    fn len(&mut self, n: usize) -> R {
        let n = u32::try_from(n).map_err(|_| xynthex_types::xenc::XencError::TooLong)?;
        self.put(&n)
    }
    fn dec(&mut self, v: Decimal) -> R {
        self.put(&v)?;
        self.put(&v.round_dp_with_strategy(6, RoundingStrategy::MidpointNearestEven))
    }
    fn opt(&mut self, v: Option<Decimal>) -> R {
        match v {
            None => self.put(&false),
            Some(v) => {
                self.put(&true)?;
                self.dec(v)
            }
        }
    }
    fn attribution(&mut self, a: &LaneAttribution) -> R {
        for v in [
            a.spread_capture,
            a.transfer_edge,
            a.inventory_pnl,
            a.quote_fees,
            a.base_fees,
            a.funding,
            a.settlement_rounding,
            a.net_pnl,
        ] {
            self.dec(v)?;
        }
        Ok(())
    }
    fn orders(&mut self, o: &OrderStats) -> R {
        for v in [
            o.orders,
            o.filled_orders,
            o.accepted_replaces,
            o.ended_filled,
            o.ended_cancelled,
            o.ended_expired,
            o.ended_open,
            o.liquidation_orders,
        ] {
            self.put(&v)?;
        }
        self.dec(o.accepted_quantity)?;
        self.dec(o.filled_quantity)?;
        self.opt(o.fill_ratio_by_count())?;
        self.opt(o.fill_ratio_by_quantity())
    }
    fn side(&mut self, s: &SideQuality) -> R {
        self.stored_side(&side_of(s))
    }
    fn stored_side(&mut self, s: &Side) -> R {
        self.put(&s.fills)?;
        self.put(&s.measured)?;
        self.put(&s.excluded)?;
        self.dec(s.measured_volume)?;
        self.opt(s.signed_markout)?;
        self.opt(s.realized_spread)?;
        self.opt(s.effective_spread)?;
        self.opt(s.price_impact)
    }
    fn quality(&mut self, q: &LaneQualityReport) -> R {
        self.put(&q.spec.horizon)?;
        self.put(&q.spec.max_mark_delay)?;
        for s in [&q.all, &q.buys, &q.sells, &q.maker, &q.taker] {
            self.side(s)?;
        }
        self.put(&q.flagged)
    }
    fn role(&mut self, r: LaneRole) -> R {
        self.put(&u8::from(r != LaneRole::Quoted))
    }
    fn lane(&mut self, l: &LaneResult) -> R {
        self.put(&l.instrument)?;
        self.role(l.role)?;
        self.attribution(&l.attribution)?;
        self.dec(l.liquidation_spread)?;
        self.dec(l.ledger.0)?;
        self.dec(l.ledger.1)?;
        self.put(&l.fills)?;
        self.dec(l.volume)?;
        self.orders(&l.orders)?;
        for o in &l.orders_by_resting {
            self.orders(o)?;
        }
        self.put(&l.rejected)?;
        self.put(&l.reduced_then_filled)?;
        self.put(&l.tape_order)?;
        self.len(l.quality.len())?;
        for q in &l.quality {
            self.quality(q)?;
        }
        Ok(())
    }
    fn account(&mut self, a: &AccountResult) -> R {
        self.put(&a.account)?;
        self.len(a.lanes.len())?;
        for l in &a.lanes {
            self.lane(l)?;
        }
        for t in [
            &a.attribution.quoted,
            &a.attribution.hedge,
            &a.attribution.all_lanes,
        ] {
            self.put(&t.lanes)?;
            self.attribution(&t.attribution)?;
            self.put(&t.fills)?;
            self.orders(&t.orders)?;
        }
        self.dec(a.account_transfers)?;
        self.dec(a.attribution.net_pnl)?;
        self.dec(a.ledger_net)?;
        self.len(a.residuals.lanes.len())?;
        for (net, pos) in &a.residuals.lanes {
            self.dec(*net)?;
            self.dec(*pos)?;
        }
        self.dec(a.residuals.quoted)?;
        self.dec(a.residuals.hedge)?;
        self.dec(a.residuals.net_pnl)?;
        self.len(a.quality.len())?;
        for q in &a.quality {
            self.group_quality(q)?;
        }
        for o in &a.orders_by_resting {
            self.orders(o)?;
        }
        self.dec(a.equity_rounding.rounding)?;
        self.dec(a.equity_rounding.bound)?;
        self.put(&a.equity_rounding.open_lanes)
    }
    fn group_quality(&mut self, q: &GroupQuality) -> R {
        self.put(&q.horizon)?;
        for s in &q.sides {
            self.stored_side(s)?;
        }
        self.put(&q.flagged)
    }
    fn parity(&mut self, c: &ChainReport) -> R {
        self.put(&c.expiry)?;
        self.put(&c.gated)?;
        let p: &ParityReport = &c.report;
        self.len(p.strikes.len())?;
        for (k, r) in &p.strikes {
            self.dec(*k)?;
            for v in [
                r.sampled,
                r.eligible,
                r.applicable,
                r.out_of_bound,
                r.longest_run,
                r.longest_not_applicable,
            ] {
                self.put(&v)?;
            }
            self.dec(r.max_deviation)?;
        }
        self.dec(p.max_dispersion)
    }
}

fn frame(out: &mut Vec<u8>, kind: u16, payload: &[u8]) -> R {
    put_frame(out, kind, payload).map_err(|_| MetricsError::Frame)
}

/// The results file of `pnl` and of the run's option chains, one parity
/// frame per chain by expiry (DES-METRICS 6).
///
/// # Errors
///
/// [`MetricsError::Encoding`] for a value that does not encode,
/// [`MetricsError::Frame`] for a frame over the frame length limit, and
/// [`MetricsError::ChainOrder`] for two chains of one expiry.
pub fn write(pnl: &PnlReport, chains: &[ChainReport]) -> Result<ResultsFile, MetricsError> {
    let mut chains: Vec<&ChainReport> = chains.iter().collect();
    chains.sort_by_key(|c| c.expiry);
    if chains.windows(2).any(|w| w[0].expiry == w[1].expiry) {
        return Err(MetricsError::ChainOrder);
    }
    let mut bytes = Vec::new();
    let mut w = W(Vec::new());
    w.put(&SCHEMA_VERSION)?;
    w.put(&env!("CARGO_PKG_VERSION").to_owned())?;
    w.put(&pnl.window.0)?;
    w.put(&pnl.window.1)?;
    w.len(pnl.accounts.len())?;
    w.len(chains.len())?;
    frame(&mut bytes, 1, &w.0)?;
    for a in &pnl.accounts {
        let mut w = W(Vec::new());
        w.account(a)?;
        frame(&mut bytes, 2, &w.0)?;
    }
    for c in chains {
        let mut w = W(Vec::new());
        w.parity(c)?;
        frame(&mut bytes, 3, &w.0)?;
    }
    let hash = *blake3::hash(&bytes).as_bytes();
    Ok(ResultsFile { bytes, hash })
}

/// The account figures of a results file that the training record scores
/// read (DES-REG 7; plan 6.1): the account's attribution net, its ledger
/// net, and the fills and accepted orders over all its lanes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccountSummary {
    /// The account.
    pub account: AccountId,
    /// The attribution net of all lanes.
    pub net_pnl: Decimal,
    /// The ledger net.
    pub ledger_net: Decimal,
    /// Fills over all lanes.
    pub fills: u64,
    /// Accepted orders over all lanes.
    pub orders: u64,
}

struct Rd<'a>(Decoder<'a>);

type G<T> = Result<T, MetricsError>;

impl Rd<'_> {
    fn get<T: Decode>(&mut self) -> G<T> {
        Ok(T::decode(&mut self.0)?)
    }
    fn len(&mut self) -> G<u32> {
        self.get::<u32>()
    }
    fn dec(&mut self) -> G<Decimal> {
        let v = self.get::<Decimal>()?;
        let shown = self.get::<Decimal>()?;
        if shown != v.round_dp_with_strategy(6, RoundingStrategy::MidpointNearestEven) {
            return Err(MetricsError::Read(
                "a reported value is not its rounding".to_owned(),
            ));
        }
        Ok(v)
    }
}

/// The account figures of a results file of schema [`SCHEMA_VERSION`]
/// (DES-METRICS 10): the whole file read by [`read`], then
/// [`Results::summaries`].
///
/// # Errors
///
/// As [`read`].
pub fn read_accounts(bytes: &[u8]) -> Result<Vec<AccountSummary>, MetricsError> {
    Ok(read(bytes)?.summaries())
}

/// A metric as stored: the exact value (its reported rounding is checked
/// on read).
pub type Metric = Decimal;

/// The attribution of a lane or a total, as stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Attribution {
    /// Spread capture.
    pub spread_capture: Metric,
    /// Transfer edge.
    pub transfer_edge: Metric,
    /// Inventory.
    pub inventory: Metric,
    /// Quote fees.
    pub quote_fees: Metric,
    /// Base fees.
    pub base_fees: Metric,
    /// Funding.
    pub funding: Metric,
    /// Settlement rounding.
    pub settlement_rounding: Metric,
    /// Net.
    pub net: Metric,
}

/// The order counts of a lane or a total, as stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Orders {
    /// Accepted orders.
    pub orders: u64,
    /// Orders with a fill.
    pub filled_orders: u64,
    /// Accepted replaces.
    pub accepted_replaces: u64,
    /// Ended filled.
    pub ended_filled: u64,
    /// Ended cancelled.
    pub ended_cancelled: u64,
    /// Ended expired.
    pub ended_expired: u64,
    /// Still open.
    pub ended_open: u64,
    /// Liquidation orders.
    pub liquidation_orders: u64,
    /// Offered quantity.
    pub offered: Metric,
    /// Filled quantity.
    pub filled: Metric,
    /// The fill ratio by count.
    pub ratio_by_count: Option<Metric>,
    /// The fill ratio by quantity.
    pub ratio_by_quantity: Option<Metric>,
}

/// One side of a fill quality report, as stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Side {
    /// Fills.
    pub fills: u64,
    /// Measured fills.
    pub measured: u64,
    /// Excluded fills.
    pub excluded: u64,
    /// Measured volume.
    pub measured_volume: Metric,
    /// Signed markout.
    pub signed_markout: Option<Metric>,
    /// Realized spread.
    pub realized_spread: Option<Metric>,
    /// Effective spread.
    pub effective_spread: Option<Metric>,
    /// Price impact.
    pub price_impact: Option<Metric>,
}

/// The fill quality of a lane at one horizon, as stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Quality {
    /// The horizon.
    pub horizon: u64,
    /// The largest mark delay.
    pub max_mark_delay: u64,
    /// All, buys, sells, maker, taker.
    pub sides: [Side; 5],
    /// Flagged fills.
    pub flagged: u64,
}

/// A lane, as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lane {
    /// The instrument.
    pub instrument: InstrumentId,
    /// True for the hedge lane.
    pub hedge: bool,
    /// The attribution.
    pub attribution: Attribution,
    /// The liquidation spread.
    pub liquidation_spread: Metric,
    /// The ledger net.
    pub ledger_net: Metric,
    /// The ledger position.
    pub ledger_position: Metric,
    /// Fills.
    pub fills: u64,
    /// Volume.
    pub volume: Metric,
    /// The orders.
    pub orders: Orders,
    /// The orders that rested at least once, and those that never rested.
    pub orders_by_resting: [Orders; 2],
    /// Rejected orders.
    pub rejected: u64,
    /// Orders reduced, then filled.
    pub reduced_then_filled: u64,
    /// Fills whose figures depend on the tape order.
    pub tape_order: u64,
    /// The fill quality per horizon.
    pub quality: Vec<Quality>,
}

/// A total over the quoted, the hedge or all lanes, as stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Total {
    /// Lanes.
    pub lanes: u64,
    /// The attribution.
    pub attribution: Attribution,
    /// Fills.
    pub fills: u64,
    /// The orders.
    pub orders: Orders,
}

/// An account frame, as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    /// The account.
    pub account: AccountId,
    /// Its lanes.
    pub lanes: Vec<Lane>,
    /// The quoted, hedge and all lane totals.
    pub totals: [Total; 3],
    /// The account transfers.
    pub transfers: Metric,
    /// The attribution net.
    pub net: Metric,
    /// The ledger net.
    pub ledger_net: Metric,
    /// Per lane: the net residual and the position residual.
    pub lane_residuals: Vec<(Metric, Metric)>,
    /// The quoted, hedge and account residuals.
    pub residuals: [Metric; 3],
    /// Fill quality over all lanes, per horizon.
    pub quality: Vec<AccountQuality>,
    /// The orders of all lanes that rested at least once, and those that
    /// never rested.
    pub orders_by_resting: [Orders; 2],
    /// The ledger equity rounding (DES-METRICS 3.5): rounded minus exact.
    pub equity_rounding: Metric,
    /// Its bound: half a quantum per open derivative lane and for the XYZ
    /// balance.
    pub equity_bound: Metric,
    /// The open derivative lanes.
    pub open_lanes: u64,
}

/// The fill quality of an account over its lanes at one horizon, as
/// stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AccountQuality {
    /// The horizon.
    pub horizon: u64,
    /// All, buys, sells, maker, taker.
    pub sides: [Side; 5],
    /// Flagged fills.
    pub flagged: u64,
}

/// One strike of a parity frame, as stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Strike {
    /// The strike.
    pub strike: Metric,
    /// Sampled, eligible, applicable, out of bound, longest run, longest
    /// not applicable.
    pub counts: [u64; 6],
    /// The largest `|d_K|`.
    pub max_deviation: Metric,
}

/// A parity frame, one option chain, as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parity {
    /// The chain's expiry `T`.
    pub expiry: SimTime,
    /// The chain has a dated future and a declared arbitrageur, so it has
    /// applicable views and may be gated (DES-METRICS 6).
    pub gated: bool,
    /// Per strike.
    pub strikes: Vec<Strike>,
    /// The largest dispersion.
    pub max_dispersion: Metric,
}

/// A whole results file, read back (DES-METRICS 10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Results {
    /// The `xynthex-metrics` version that wrote it.
    pub version: String,
    /// The window `t_s`, `t_e`.
    pub window: (SimTime, SimTime),
    /// The account frames, by account.
    pub accounts: Vec<Account>,
    /// The parity frames, one per chain, by expiry.
    pub parity: Vec<Parity>,
}

impl Rd<'_> {
    fn opt_value(&mut self) -> G<Option<Decimal>> {
        if self.get::<bool>()? {
            Ok(Some(self.dec()?))
        } else {
            Ok(None)
        }
    }
    fn attribution_full(&mut self) -> G<Attribution> {
        Ok(Attribution {
            spread_capture: self.dec()?,
            transfer_edge: self.dec()?,
            inventory: self.dec()?,
            quote_fees: self.dec()?,
            base_fees: self.dec()?,
            funding: self.dec()?,
            settlement_rounding: self.dec()?,
            net: self.dec()?,
        })
    }
    fn orders_full(&mut self) -> G<Orders> {
        Ok(Orders {
            orders: self.get()?,
            filled_orders: self.get()?,
            accepted_replaces: self.get()?,
            ended_filled: self.get()?,
            ended_cancelled: self.get()?,
            ended_expired: self.get()?,
            ended_open: self.get()?,
            liquidation_orders: self.get()?,
            offered: self.dec()?,
            filled: self.dec()?,
            ratio_by_count: self.opt_value()?,
            ratio_by_quantity: self.opt_value()?,
        })
    }
    fn side_full(&mut self) -> G<Side> {
        Ok(Side {
            fills: self.get()?,
            measured: self.get()?,
            excluded: self.get()?,
            measured_volume: self.dec()?,
            signed_markout: self.opt_value()?,
            realized_spread: self.opt_value()?,
            effective_spread: self.opt_value()?,
            price_impact: self.opt_value()?,
        })
    }
    fn lane_full(&mut self) -> G<Lane> {
        let instrument = self.get::<InstrumentId>()?;
        let hedge = match self.get::<u8>()? {
            0 => false,
            1 => true,
            _ => return Err(MetricsError::Read("a lane role".to_owned())),
        };
        let attribution = self.attribution_full()?;
        let liquidation_spread = self.dec()?;
        let ledger_net = self.dec()?;
        let ledger_position = self.dec()?;
        let fills = self.get()?;
        let volume = self.dec()?;
        let orders = self.orders_full()?;
        let orders_by_resting = [self.orders_full()?, self.orders_full()?];
        let rejected = self.get()?;
        let reduced_then_filled = self.get()?;
        let tape_order = self.get()?;
        let mut quality = Vec::new();
        for _ in 0..self.len()? {
            let horizon = self.get()?;
            let max_mark_delay = self.get()?;
            let mut sides = [Side::default(); 5];
            for s in &mut sides {
                *s = self.side_full()?;
            }
            quality.push(Quality {
                horizon,
                max_mark_delay,
                sides,
                flagged: self.get()?,
            });
        }
        Ok(Lane {
            instrument,
            hedge,
            attribution,
            liquidation_spread,
            ledger_net,
            ledger_position,
            fills,
            volume,
            orders,
            orders_by_resting,
            rejected,
            reduced_then_filled,
            tape_order,
            quality,
        })
    }
    fn account_full(&mut self) -> G<Account> {
        let account = self.get::<AccountId>()?;
        let mut lanes = Vec::new();
        for _ in 0..self.len()? {
            lanes.push(self.lane_full()?);
        }
        let mut totals = [Total::default(); 3];
        for t in &mut totals {
            *t = Total {
                lanes: self.get()?,
                attribution: self.attribution_full()?,
                fills: self.get()?,
                orders: self.orders_full()?,
            };
        }
        let transfers = self.dec()?;
        let net = self.dec()?;
        let ledger_net = self.dec()?;
        let mut lane_residuals = Vec::new();
        for _ in 0..self.len()? {
            lane_residuals.push((self.dec()?, self.dec()?));
        }
        let residuals = [self.dec()?, self.dec()?, self.dec()?];
        let mut quality = Vec::new();
        for _ in 0..self.len()? {
            let horizon = self.get()?;
            let mut sides = [Side::default(); 5];
            for s in &mut sides {
                *s = self.side_full()?;
            }
            quality.push(AccountQuality {
                horizon,
                sides,
                flagged: self.get()?,
            });
        }
        let orders_by_resting = [self.orders_full()?, self.orders_full()?];
        let equity_rounding = self.dec()?;
        let equity_bound = self.dec()?;
        let open_lanes = self.get()?;
        self.0.finish()?;
        Ok(Account {
            account,
            lanes,
            totals,
            transfers,
            net,
            ledger_net,
            lane_residuals,
            residuals,
            quality,
            orders_by_resting,
            equity_rounding,
            equity_bound,
            open_lanes,
        })
    }
    fn parity_full(&mut self) -> G<Parity> {
        let expiry = self.get::<SimTime>()?;
        let gated = self.get::<bool>()?;
        let mut strikes = Vec::new();
        for _ in 0..self.len()? {
            let strike = self.dec()?;
            let mut counts = [0_u64; 6];
            for c in &mut counts {
                *c = self.get()?;
            }
            strikes.push(Strike {
                strike,
                counts,
                max_deviation: self.dec()?,
            });
        }
        let max_dispersion = self.dec()?;
        self.0.finish()?;
        Ok(Parity {
            expiry,
            gated,
            strikes,
            max_dispersion,
        })
    }
}

/// Reads a whole results file of schema [`SCHEMA_VERSION`] (DES-METRICS
/// 10): every frame checked and decoded to its end, every reported value
/// checked against its exact value's rounding.
///
/// # Errors
///
/// [`MetricsError::Read`] for a file that is not a results file of this
/// schema.
pub fn read(bytes: &[u8]) -> Result<Results, MetricsError> {
    let bad = |s: &str| MetricsError::Read(s.to_owned());
    let mut r = FrameReader::new(bytes, "results.xr");
    let mut next = || match r.next_frame() {
        Ok(Next::Frame(f)) => Ok(Some((f.kind, f.payload.to_vec()))),
        Ok(Next::End) => Ok(None),
        Ok(_) => Err(bad("a torn frame")),
        Err(e) => Err(MetricsError::Read(e.to_string())),
    };
    let Some((1, header)) = next()? else {
        return Err(bad("no header frame"));
    };
    let mut h = Rd(Decoder::new(&header));
    if h.get::<u16>()? != SCHEMA_VERSION {
        return Err(bad("schema version"));
    }
    let version = h.get::<String>()?;
    let window = (h.get::<SimTime>()?, h.get::<SimTime>()?);
    let n = h.len()?;
    let chains = h.len()?;
    h.0.finish()?;
    let mut accounts: Vec<Account> = Vec::new();
    for _ in 0..n {
        let Some((2, body)) = next()? else {
            return Err(bad("an account frame is missing"));
        };
        let a = Rd(Decoder::new(&body)).account_full()?;
        if accounts.last().is_some_and(|l| l.account >= a.account) {
            return Err(bad("accounts not in ascending order"));
        }
        accounts.push(a);
    }
    let mut parity: Vec<Parity> = Vec::new();
    for _ in 0..chains {
        let Some((3, body)) = next()? else {
            return Err(bad("a parity frame is missing"));
        };
        let p = Rd(Decoder::new(&body)).parity_full()?;
        if parity.last().is_some_and(|l| l.expiry >= p.expiry) {
            return Err(bad("chains not in ascending expiry"));
        }
        parity.push(p);
    }
    if next()?.is_some() {
        return Err(bad("a frame after the last"));
    }
    Ok(Results {
        version,
        window,
        accounts,
        parity,
    })
}

impl Results {
    /// The account summaries [`read_accounts`] gives.
    #[must_use]
    pub fn summaries(&self) -> Vec<AccountSummary> {
        self.accounts.iter().map(Account::summary).collect()
    }
}

impl Account {
    /// Its [`AccountSummary`].
    #[must_use]
    pub fn summary(&self) -> AccountSummary {
        AccountSummary {
            account: self.account,
            net_pnl: self.net,
            ledger_net: self.ledger_net,
            fills: self.totals[2].fills,
            orders: self.totals[2].orders.orders,
        }
    }
}

/// The summary file `summary.xr` of a results file (DES-BENCH 10.1;
/// `docs/design/registry.md` 12.3): the header frame, the account frame of
/// each of `accounts`, and every parity frame, each copied byte for byte
/// in the order of `results.xr`. A pure function of `results` and the
/// account set. The header is the results file's own, so its counts are
/// those of `results.xr`, not of the summary. An account of `accounts`
/// with no frame in `results.xr` (no activity in the window) has none in
/// the summary either.
///
/// # Errors
///
/// [`MetricsError::Read`] when `results` is not a whole results file of
/// this schema.
pub fn summary(results: &[u8], accounts: &[AccountId]) -> Result<Vec<u8>, MetricsError> {
    read(results)?;
    let wanted: std::collections::BTreeSet<AccountId> = accounts.iter().copied().collect();
    let mut out = Vec::new();
    let mut r = FrameReader::new(results, "results.xr");
    loop {
        match r.next_frame() {
            Ok(Next::Frame(f)) => {
                let keep = match f.kind {
                    2 => {
                        let a = AccountId::decode(&mut Decoder::new(f.payload))?;
                        wanted.contains(&a)
                    }
                    _ => true,
                };
                if keep {
                    out.extend_from_slice(f.bytes);
                }
            }
            Ok(Next::End) => break,
            Ok(_) => return Err(MetricsError::Read("a torn frame".to_owned())),
            Err(e) => return Err(MetricsError::Read(e.to_string())),
        }
    }
    Ok(out)
}

/// Reads a summary file (DES-BENCH 10.1): one header frame of schema
/// [`SCHEMA_VERSION`], then account frames in ascending account order, then
/// parity frames in ascending expiry, each decoded to its end with every
/// reported value checked. Returns the account summaries.
///
/// # Errors
///
/// [`MetricsError::Read`] for a file that is not a summary of this schema.
pub fn read_summary(bytes: &[u8]) -> Result<Vec<AccountSummary>, MetricsError> {
    let (accounts, _) = read_summary_frames(bytes)?;
    Ok(accounts.iter().map(Account::summary).collect())
}

/// Reads a summary file as [`read_summary`] does and returns its account
/// and parity frames whole (XM6-17c: the DES-BENCH 9 figures of an entry).
///
/// # Errors
///
/// As [`read_summary`].
pub fn read_summary_frames(bytes: &[u8]) -> Result<(Vec<Account>, Vec<Parity>), MetricsError> {
    let bad = |s: &str| MetricsError::Read(s.to_owned());
    let mut r = FrameReader::new(bytes, "summary.xr");
    let mut frames = Vec::new();
    loop {
        match r.next_frame() {
            Ok(Next::Frame(f)) => frames.push((f.kind, f.payload.to_vec())),
            Ok(Next::End) => break,
            Ok(_) => return Err(bad("a torn frame")),
            Err(e) => return Err(MetricsError::Read(e.to_string())),
        }
    }
    let mut it = frames.into_iter().peekable();
    let Some((1, header)) = it.next() else {
        return Err(bad("no header frame"));
    };
    let mut h = Rd(Decoder::new(&header));
    if h.get::<u16>()? != SCHEMA_VERSION {
        return Err(bad("schema version"));
    }
    let _version = h.get::<String>()?;
    let _window = (h.get::<SimTime>()?, h.get::<SimTime>()?);
    let n = h.len()?;
    let chains = h.len()?;
    h.0.finish()?;
    let mut accounts: Vec<Account> = Vec::new();
    while let Some((2, body)) = it.peek() {
        let a = Rd(Decoder::new(body)).account_full()?;
        if accounts.last().is_some_and(|l| l.account >= a.account) {
            return Err(bad("accounts not in ascending order"));
        }
        accounts.push(a);
        it.next();
    }
    let mut parity: Vec<Parity> = Vec::new();
    for (kind, body) in it {
        if kind != 3 {
            return Err(bad("a frame out of place"));
        }
        let p = Rd(Decoder::new(&body)).parity_full()?;
        if parity.last().is_some_and(|l| l.expiry >= p.expiry) {
            return Err(bad("chains not in ascending expiry"));
        }
        parity.push(p);
    }
    if accounts.len() > n as usize || parity.len() != chains as usize {
        return Err(bad("frame counts do not fit the header"));
    }
    Ok((accounts, parity))
}
