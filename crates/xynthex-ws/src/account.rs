//! The account view of one connection, sans IO (`docs/design/gateway.md`
//! 13.8.4): open orders, positions, the last liquidation status and the
//! last released collateral view, built from the account's committed
//! records and held collateral views, never from market data.
//!
//! The state starts from a snapshot of the account and then applies each
//! record in `acctSeq` order; each change is rendered as one update frame
//! carrying the `seq` and `t` of the input that made it, so the client can
//! drop updates older than its snapshot.

use std::collections::BTreeMap;

use xynthex_core::ledger::{CarriedLegs, PositionSide};
use xynthex_core::liquidation::LiquidationRecord;
use xynthex_core::outputs::{AdlFill, CoreOutput, Fill};
use xynthex_core::triggers::TriggerEvent;
use xynthex_core::venue::VenueOutput;
use xynthex_gateway::feeds::HeldCollateral;
use xynthex_gateway::positions::{LegLots, PositionEconomics};
use xynthex_gateway::reports::{AccountSnapshot, AsOf, LiquidationPhase, OrderStatus, Record};

use crate::render;
use crate::wire::{Digits, Digits128, Published};
use crate::wire_orders::{
    AccountAnswer, ClosedTotals, Collateral, CollateralTotals, EquityPoint, Liquidation, OpenOrder,
    OrderServer, Position, PositionMargin, PositionView, SettledRow, Signed, SignedLots,
    TriggerRow,
};

/// The legs of a derivative, in the order their rows go.
const LEGS: [PositionSide; 2] = [PositionSide::Long, PositionSide::Short];

/// One account's view as the edge renders it.
#[derive(Debug, Clone, Default)]
pub struct AccountView {
    orders: BTreeMap<u64, OpenOrder>,
    /// Open triggers of the account's sessions, by trigger id (XM8-15b).
    triggers: BTreeMap<u64, TriggerRow>,
    /// Limit prices of open orders, from `Accepted` and `Replaced`.
    prices: BTreeMap<u64, u128>,
    /// Net lots; a hedged account's derivatives are in `legs` instead.
    positions: BTreeMap<u32, i64>,
    /// The account is in hedge mode (ADR 0028).
    hedged: bool,
    /// Its open legs, by derivative.
    legs: BTreeMap<u32, LegLots>,
    liquidation: Option<Liquidation>,
    collateral: Option<Collateral>,
    /// The equity curve before the snapshot (XM8-16).
    equity: Vec<EquityPoint>,
    /// The account's last settlements, oldest first (XM8-18).
    settled: std::collections::VecDeque<SettledRow>,
    seq: u64,
    t: u64,
    /// The subscription asked for Greeks: each view is priced as it is
    /// taken (ADR 0024 section 4).
    greeks: bool,
}

const fn status(s: OrderStatus) -> &'static str {
    match s {
        OrderStatus::New => "new",
        OrderStatus::PartiallyFilled => "partiallyFilled",
        OrderStatus::Filled => "filled",
        OrderStatus::Cancelled(_) => "cancelled",
    }
}

const fn terminal(s: OrderStatus) -> bool {
    matches!(s, OrderStatus::Filled | OrderStatus::Cancelled(_))
}

impl AccountView {
    /// An empty view.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A view seeded from the hub's account snapshot (gateway 09e
    /// `AccountSnapshot`), in wire terms: `seq` and `t` are the input of the
    /// last record the state includes; `orders` carry their limit prices.
    #[must_use]
    pub fn seeded(
        seq: u64,
        t: u64,
        orders: Vec<OpenOrder>,
        positions: impl IntoIterator<Item = (u32, i64)>,
        liquidation: Option<Liquidation>,
        collateral: Option<&HeldCollateral>,
    ) -> Self {
        let mut v = Self {
            seq,
            t,
            ..Self::default()
        };
        for o in orders {
            v.prices.insert(o.order_id.0, o.price.0);
            v.orders.insert(o.order_id.0, o);
        }
        v.positions = positions.into_iter().filter(|(_, l)| *l != 0).collect();
        v.liquidation = liquidation;
        if let Some(h) = collateral {
            let _ = v.collateral(h);
        }
        v
    }

    /// The view of the hub's account snapshot (13.8.4; XM4-09e): the one
    /// conversion the WS `accountSnapshot` and REST `GET /api/v1/account`
    /// share (ADR 0024).
    #[must_use]
    pub fn of_snapshot(snap: &AccountSnapshot) -> Self {
        Self::of_snapshot_with(snap, false)
    }

    /// [`Self::of_snapshot`], with the positions' Greeks in its collateral
    /// view, and in the later ones, when `greeks`.
    #[must_use]
    pub fn of_snapshot_with(snap: &AccountSnapshot, greeks: bool) -> Self {
        let orders = snap
            .orders
            .iter()
            .map(|o| OpenOrder {
                order_id: Digits(o.order.0),
                cl_ord_id: Digits(o.cl_ord_id.0),
                session: o.owner_session,
                instrument: o.instrument.0,
                side: render::side(o.side).to_owned(),
                position_side: o.leg.map(|l| render::position_side(l).to_owned()),
                display_qty: o.display.map(|d| Digits(d.0)),
                price: Digits128(o.price.0),
                leaves: Digits(o.open.0),
                cum_qty: Digits(o.filled.0),
                status: match o.status {
                    OrderStatus::PartiallyFilled => "partiallyFilled",
                    _ => "new",
                }
                .to_owned(),
            })
            .collect();
        let liquidation = snap.liquidation.map(|l| {
            let (state, outcome) = match l.phase {
                LiquidationPhase::Started => ("started", "none"),
                LiquidationPhase::Working(o) | LiquidationPhase::Ended(o) => {
                    (render::liquidation_state(o), render::outcome(o))
                }
            };
            Liquidation {
                state: state.to_owned(),
                outcome: outcome.to_owned(),
                seq: Digits(l.seq),
                t: Digits(l.t.0),
            }
        });
        let triggers = snap
            .triggers
            .iter()
            .map(|t| render::trigger_row(t.id, t.owner_session, &t.trigger));
        let mut view = Self::seeded(
            snap.seq,
            snap.t.0,
            orders,
            // A hedged account's derivatives show their legs instead.
            snap.positions
                .iter()
                .filter(|(i, _)| !snap.legs.contains_key(i))
                .map(|(i, l)| (i.0, *l)),
            liquidation,
            None,
        )
        .with_legs(snap.hedged, snap.legs.iter().map(|(i, l)| (i.0, *l)))
        .with_triggers(triggers)
        .with_equity(snap.equity.iter().map(|p| (p.t.0, p.equity)))
        .with_settled(snap.settled.iter().map(|s| SettledRow {
            seq: Digits(s.seq),
            t: Digits(s.t.0),
            instrument: s.instrument.0,
            position_side: s.leg.map(|l| render::position_side(l).to_owned()),
            lots: SignedLots(s.lots),
            price: Published::from(s.price),
            cash: Signed(s.cash),
            at_run_start: s.at_run_start.clone(),
        }));
        view.greeks = greeks;
        if let Some(h) = snap.collateral.as_deref() {
            let _ = view.collateral(h);
        }
        view
    }

    /// The view with the account's position mode and, in hedge mode, its
    /// open legs by derivative (ADR 0028).
    #[must_use]
    pub fn with_legs(
        mut self,
        hedged: bool,
        legs: impl IntoIterator<Item = (u32, LegLots)>,
    ) -> Self {
        self.hedged = hedged;
        self.legs = legs.into_iter().filter(|(_, l)| !l.is_flat()).collect();
        self
    }

    /// The REST answer of the view (ADR 0024): the snapshot frame's
    /// collateral totals, liquidation and settlements, and the number of its
    /// positions.
    #[must_use]
    pub fn answer(&self) -> AccountAnswer {
        let OrderServer::AccountSnapshot {
            seq,
            t,
            positions,
            collateral,
            liquidation,
            settled,
            ..
        } = self.snapshot(0)
        else {
            unreachable!("snapshot() is an accountSnapshot")
        };
        AccountAnswer {
            seq,
            t,
            position_count: u64::try_from(positions.len()).unwrap_or(u64::MAX),
            collateral: collateral.as_ref().map(CollateralTotals::from),
            liquidation,
            settled,
            position_mode: render::position_mode(self.hedged).to_owned(),
            previous_run: None,
        }
    }

    /// The view with the account's equity curve so far (XM8-16).
    #[must_use]
    pub fn with_equity(mut self, points: impl IntoIterator<Item = (u64, i128)>) -> Self {
        self.equity = points
            .into_iter()
            .map(|(t, equity)| EquityPoint {
                t: Digits(t),
                equity: Signed(equity),
            })
            .collect();
        self
    }

    /// The view with the snapshot's settlements, oldest first (XM8-18).
    #[must_use]
    pub fn with_settled(mut self, settled: impl IntoIterator<Item = SettledRow>) -> Self {
        self.settled = settled.into_iter().collect();
        self
    }

    /// The view with the snapshot's open triggers (XM8-15b).
    #[must_use]
    pub fn with_triggers(mut self, triggers: impl IntoIterator<Item = TriggerRow>) -> Self {
        self.triggers = triggers.into_iter().map(|t| (t.trigger_id.0, t)).collect();
        self
    }

    /// The `seq` of the last input applied.
    #[must_use]
    pub const fn seq(&self) -> u64 {
        self.seq
    }

    /// The open positions, by instrument; a hedged account's derivatives
    /// by leg, the long one first.
    fn position_rows(&self) -> Vec<Position> {
        let mut rows: Vec<Position> = self
            .positions
            .iter()
            .map(|(i, l)| Position {
                position_id: None,
                instrument: *i,
                position_side: None,
                lots: SignedLots(*l),
            })
            .collect();
        for (i, legs) in &self.legs {
            for leg in LEGS {
                if legs.leg(leg) != 0 {
                    rows.push(Position {
                        position_id: Some(render::leg_id(*i, leg)),
                        instrument: *i,
                        position_side: Some(render::position_side(leg).to_owned()),
                        lots: SignedLots(legs.leg(leg)),
                    });
                }
            }
        }
        // Stable: the legs of one instrument keep their order.
        rows.sort_by_key(|p| p.instrument);
        rows
    }

    /// The snapshot frame answering `subscribe` request `id`.
    #[must_use]
    pub fn snapshot(&self, id: u32) -> OrderServer {
        OrderServer::AccountSnapshot {
            id,
            seq: Digits(self.seq),
            t: Digits(self.t),
            orders: self.orders.values().cloned().collect(),
            triggers: self.triggers.values().cloned().collect(),
            position_mode: Some(render::position_mode(self.hedged).to_owned()),
            positions: self.position_rows(),
            collateral: self.collateral.clone(),
            liquidation: self.liquidation.clone(),
            equity_history: self.equity.clone(),
            settled: self.settled.iter().cloned().collect(),
        }
    }

    fn order(&mut self, a: &AsOf, seq: u64, t: u64) -> OrderServer {
        let id = a.order.0;
        let price = self.prices.get(&id).copied().unwrap_or(0);
        let row = OpenOrder {
            order_id: Digits(id),
            cl_ord_id: Digits(a.cl_ord_id.0),
            session: a.owner_session,
            instrument: a.instrument.0,
            side: render::side(a.side).to_owned(),
            position_side: a.leg.map(|l| render::position_side(l).to_owned()),
            display_qty: a.display.map(|d| Digits(d.0)),
            price: Digits128(price),
            leaves: Digits(a.leaves.0),
            cum_qty: Digits(a.cum_qty),
            status: status(a.status).to_owned(),
        };
        if terminal(a.status) {
            self.orders.remove(&id);
            self.prices.remove(&id);
        } else {
            self.orders.insert(id, row.clone());
        }
        OrderServer::OpenOrder {
            seq: Digits(seq),
            t: Digits(t),
            order_id: row.order_id,
            cl_ord_id: row.cl_ord_id,
            session: row.session,
            instrument: row.instrument,
            side: row.side,
            position_side: row.position_side,
            display_qty: row.display_qty,
            price: row.price,
            leaves: row.leaves,
            cum_qty: row.cum_qty,
            status: row.status,
        }
    }

    fn position(&mut self, instrument: u32, lots: i64, seq: u64, t: u64) -> OrderServer {
        if lots == 0 {
            self.positions.remove(&instrument);
        } else {
            self.positions.insert(instrument, lots);
        }
        OrderServer::Position {
            seq: Digits(seq),
            t: Digits(t),
            position_id: None,
            instrument,
            position_side: None,
            lots: SignedLots(lots),
        }
    }

    /// The legs of `instrument` are `now` (ADR 0028): one frame for each
    /// that changed, a closed one with `lots` 0.
    fn legs(
        &mut self,
        instrument: u32,
        now: LegLots,
        seq: u64,
        t: u64,
        out: &mut Vec<OrderServer>,
    ) {
        let before = self.legs.remove(&instrument).unwrap_or_default();
        if !now.is_flat() {
            self.legs.insert(instrument, now);
        }
        for leg in LEGS {
            if before.leg(leg) != now.leg(leg) {
                out.push(OrderServer::Position {
                    seq: Digits(seq),
                    t: Digits(t),
                    position_id: Some(render::leg_id(instrument, leg)),
                    instrument,
                    position_side: Some(render::position_side(leg).to_owned()),
                    lots: SignedLots(now.leg(leg)),
                });
            }
        }
    }

    /// Applies one record of the account; returns the update frames.
    pub fn apply(&mut self, r: &Record) -> Vec<OrderServer> {
        let (seq, t) = (r.seq, r.t.0);
        self.seq = self.seq.max(seq);
        self.t = self.t.max(t);
        let mut out = Vec::new();
        match &r.output {
            VenueOutput::Core(CoreOutput::Accepted { order, limit, .. }) => {
                self.prices.insert(order.0, limit.0);
            }
            VenueOutput::Core(CoreOutput::Replaced { order, price, .. }) => {
                self.prices.insert(order.0, price.0);
            }
            // A hedged account's derivative: its legs after the output, as
            // the hub booked them (ADR 0028).
            VenueOutput::Core(CoreOutput::Fill(Fill { instrument, .. }))
            | VenueOutput::Core(CoreOutput::AdlClose(AdlFill { instrument, .. }))
            | VenueOutput::CarriedLegs(CarriedLegs { instrument, .. })
                if r.legs.is_some() =>
            {
                let now = r.legs.unwrap_or_default();
                self.legs(instrument.0, now, seq, t, &mut out);
            }
            // Its frame is the connection's to write (`OrderConn::drain`),
            // since the session's reports may have carried it.
            VenueOutput::PositionModeChanged(change) => self.hedged = change.hedge,
            // A derivative of a hedged account: its legs follow in the same
            // input. A spot position has none.
            VenueOutput::Carried(_) if r.legs.is_some() => {}
            VenueOutput::Core(CoreOutput::Fill(f)) => {
                let now = self.positions.get(&f.instrument.0).copied().unwrap_or(0);
                let qty = i64::try_from(f.qty.0).unwrap_or(i64::MAX);
                let lots = match f.side {
                    xynthex_core::orders::Side::Buy => now.saturating_add(qty),
                    xynthex_core::orders::Side::Sell => now.saturating_sub(qty),
                };
                out.push(self.position(f.instrument.0, lots, seq, t));
            }
            VenueOutput::Core(CoreOutput::AdlClose(adl)) => {
                out.push(self.position(adl.instrument.0, adl.position, seq, t));
            }
            // A position carried from the previous run (ADR 0026).
            VenueOutput::Carried(c) => {
                out.push(self.position(c.instrument.0, c.q, seq, t));
            }
            // A carried position settled at the run change (ADR 0026): one
            // `settled`; it held no position in this run.
            VenueOutput::CarrySettled(c) => {
                let settled = SettledRow {
                    seq: Digits(seq),
                    t: Digits(t),
                    instrument: 0,
                    position_side: None,
                    lots: SignedLots(c.q),
                    price: Published::from(c.price),
                    cash: Signed(c.cash),
                    at_run_start: Some(c.symbol.clone()),
                };
                if self.settled.len() == xynthex_gateway::reports::MAX_SETTLED {
                    self.settled.pop_front();
                }
                self.settled.push_back(settled.clone());
                out.push(OrderServer::Settled { row: settled });
            }
            VenueOutput::Expiry(e) => {
                // The record holds this account's rows only (the hub's
                // routing): one `settled` each, one per leg in hedge mode,
                // then the position clears.
                for s in &e.settlements {
                    for row in e.closed(s) {
                        let settled = SettledRow {
                            seq: Digits(seq),
                            t: Digits(t),
                            instrument: s.instrument.0,
                            position_side: row.leg.map(|l| render::position_side(l).to_owned()),
                            lots: SignedLots(row.q),
                            price: Published::from(s.price),
                            cash: Signed(row.amount),
                            at_run_start: None,
                        };
                        if self.settled.len() == xynthex_gateway::reports::MAX_SETTLED {
                            self.settled.pop_front();
                        }
                        self.settled.push_back(settled.clone());
                        out.push(OrderServer::Settled { row: settled });
                    }
                    if self.legs.contains_key(&s.instrument.0) {
                        self.legs(s.instrument.0, LegLots::default(), seq, t, &mut out);
                    }
                    if self.positions.contains_key(&s.instrument.0) {
                        out.push(self.position(s.instrument.0, 0, seq, t));
                    }
                }
            }
            VenueOutput::Liquidation(l) => {
                let (state, outcome) = match l {
                    LiquidationRecord::Started(_) => ("started", "none"),
                    LiquidationRecord::Ended { outcome, .. } => (
                        render::liquidation_state(*outcome),
                        render::outcome(*outcome),
                    ),
                    #[allow(unreachable_patterns)]
                    _ => return out,
                };
                self.liquidation = Some(Liquidation {
                    state: state.to_owned(),
                    outcome: outcome.to_owned(),
                    seq: Digits(seq),
                    t: Digits(t),
                });
            }
            VenueOutput::Trigger(e) => {
                let (id, status) = match e {
                    TriggerEvent::Accepted { id, trigger } => {
                        let row = render::trigger_row(*id, r.owner_session, trigger);
                        self.triggers.insert(id.0, row);
                        (id.0, "open")
                    }
                    TriggerEvent::Fired { id, .. } => (id.0, "fired"),
                    TriggerEvent::Cancelled { id, .. } => (id.0, "cancelled"),
                    TriggerEvent::Rejected { .. } | TriggerEvent::Deferred { .. } => return out,
                };
                let row = if status == "open" {
                    self.triggers.get(&id).cloned()
                } else {
                    self.triggers.remove(&id)
                };
                if let Some(trigger) = row {
                    out.push(OrderServer::OpenTrigger {
                        seq: Digits(seq),
                        t: Digits(t),
                        status: status.to_owned(),
                        trigger,
                    });
                }
            }
            _ => {}
        }
        if let Some(a) = &r.as_of {
            // The order row after this output; the position frame (a fill)
            // goes first, then the order.
            out.push(self.order(a, seq, t));
        }
        out
    }

    /// Applies a released collateral view (held until its feed releases,
    /// 13.8.4); returns its frame. A view older than the one held is kept
    /// out, since views can arrive after a later record.
    pub fn collateral(&mut self, h: &HeldCollateral) -> Option<OrderServer> {
        if self.collateral.as_ref().is_some_and(|c| c.seq.0 > h.seq) {
            return None;
        }
        // Priced by the hub when the view was committed (XM8-16).
        let margins = h
            .margins
            .iter()
            .map(|(i, im, mm)| PositionMargin {
                instrument: i.0,
                im: Signed(*im),
                mm: Signed(*mm),
            })
            .collect();
        let mut positions: Vec<PositionView> = h.positions.iter().map(position_view).collect();
        let greeks = self.greeks.then(|| {
            let (rows, totals) = crate::greeks::account(&h.positions, &h.specs);
            for (row, g) in positions.iter_mut().zip(rows) {
                row.greeks = g;
            }
            totals
        });
        let v = &h.view;
        let c = Collateral {
            seq: Digits(h.seq),
            t: Digits(h.t.0),
            cash: Signed(v.cash_usdc),
            xyz: Signed(v.xyz),
            equity: Signed(v.equity),
            collateral: Signed(v.collateral),
            im: Signed(v.im),
            mm: Signed(v.mm),
            margins,
            positions,
            closed: Some(ClosedTotals {
                realised: Signed(h.closed.realised),
                fees: Signed(h.closed.fees),
                funding: Signed(h.closed.funding),
            }),
            greeks,
        };
        self.collateral = Some(c.clone());
        Some(OrderServer::Collateral {
            seq: c.seq,
            t: c.t,
            cash: c.cash,
            xyz: c.xyz,
            equity: c.equity,
            collateral: c.collateral,
            im: c.im,
            mm: c.mm,
            margins: c.margins,
            positions: c.positions,
            closed: c.closed,
            greeks: c.greeks,
        })
    }
}

/// One position's economics on the wire (ADR 0024), with no margin and no
/// Greeks (the REST rows, and a view subscribed with `greeks`, add them).
#[must_use]
pub fn position_view(p: &PositionEconomics) -> PositionView {
    PositionView {
        position_id: p.leg.map_or_else(
            || p.instrument.0.to_string(),
            |leg| render::leg_id(p.instrument.0, leg),
        ),
        instrument: p.instrument.0,
        position_side: p.leg.map(|leg| render::position_side(leg).to_owned()),
        lots: SignedLots(p.position.q),
        basis: Signed(p.position.basis),
        entry_price: p.entry_price.map(Published::from),
        mark: p.mark.map(Published::from),
        upnl: p.upnl.map(Signed),
        realised: Signed(p.position.realised),
        fees: Signed(p.position.fees),
        funding: Signed(p.position.funding),
        im: None,
        mm: None,
        greeks: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xynthex_core::ledger::collateral::{AccountState, CollateralView};
    use xynthex_core::orders::{Owner, Side};
    use xynthex_core::outputs::{Fill, Liquidity, Terminal};
    use xynthex_types::{
        AccountId, ClOrdId, ExecId, InstrumentId, Lots, OrderId, Seq, SessionId, SimTime, Ticks,
        TradeId,
    };

    fn as_of(leaves: u64, cum: u64, status: OrderStatus) -> AsOf {
        AsOf {
            order: OrderId(5001),
            owner_session: 2,
            instrument: InstrumentId(42),
            side: Side::Buy,
            leg: None,
            display: None,
            cl_ord_id: ClOrdId(12),
            cum_qty: cum,
            cum_cash: 0,
            leaves: Lots(leaves),
            status,
        }
    }

    fn rec(seq: u64, output: VenueOutput, as_of: Option<AsOf>) -> Record {
        Record {
            acct_seq: seq,
            seq,
            index: 0,
            t: SimTime(seq * 10),
            output,
            owner_session: 2,
            requesting_session: None,
            request_ref: None,
            as_of,
            position_side: None,
            legs: None,
            trigger: None,
            expired: false,
        }
    }

    fn fill(seq: u64, qty: u64, leaves: u64) -> VenueOutput {
        VenueOutput::Core(CoreOutput::Fill(Fill {
            exec: ExecId {
                seq: Seq(seq),
                index: 0,
            },
            trade: TradeId(seq),
            order: OrderId(5001),
            account: AccountId(7),
            instrument: InstrumentId(42),
            side: Side::Buy,
            liquidity: Liquidity::Maker,
            price: Ticks(3001),
            qty: Lots(qty),
            leaves: Lots(leaves),
            fee: 0,
            leg: None,
        }))
    }

    #[test]
    fn an_order_lives_from_accepted_to_done_with_its_price_and_position() {
        let mut v = AccountView::new();
        let accepted = VenueOutput::Core(CoreOutput::Accepted {
            order: OrderId(5001),
            owner: Owner::Session(SessionId(2)),
            cl_ord_id: ClOrdId(12),
            instrument: InstrumentId(42),
            limit: Ticks(3001),
            side: xynthex_core::orders::Side::Buy,
            qty: xynthex_types::Lots(1),
            display: None,
        });
        let up = v.apply(&rec(1, accepted, Some(as_of(10, 0, OrderStatus::New))));
        assert!(
            matches!(&up[..], [OrderServer::OpenOrder { price, leaves, .. }] if price.0 == 3001 && leaves.0 == 10)
        );

        let up = v.apply(&rec(
            2,
            fill(2, 4, 6),
            Some(as_of(6, 4, OrderStatus::PartiallyFilled)),
        ));
        assert!(
            matches!(&up[0], OrderServer::Position { lots, instrument: 42, .. } if lots.0 == 4)
        );
        assert!(
            matches!(&up[1], OrderServer::OpenOrder { status, .. } if status == "partiallyFilled")
        );

        let OrderServer::AccountSnapshot {
            seq,
            orders,
            positions,
            ..
        } = v.snapshot(1)
        else {
            panic!("a snapshot")
        };
        assert_eq!(seq.0, 2);
        assert_eq!(orders.len(), 1);
        assert_eq!(orders[0].price.0, 3001);
        assert_eq!(positions[0].lots.0, 4);

        let done = VenueOutput::Core(CoreOutput::Done {
            order: OrderId(5001),
            terminal: Terminal::Filled,
        });
        let up = v.apply(&rec(3, done, Some(as_of(0, 10, OrderStatus::Filled))));
        assert!(matches!(&up[..], [OrderServer::OpenOrder { status, .. }] if status == "filled"));
        let OrderServer::AccountSnapshot { orders, .. } = v.snapshot(2) else {
            panic!("a snapshot")
        };
        assert!(orders.is_empty(), "an ended order leaves the view");
    }

    #[test]
    fn a_collateral_view_older_than_the_one_held_is_not_sent() {
        let view = |seq: u64, cash: i128| HeldCollateral {
            seq,
            t: SimTime(seq),
            margins: Vec::new(),
            positions: Vec::new(),
            specs: std::sync::Arc::default(),
            closed: xynthex_gateway::feeds::ClosedTotals {
                realised: cash,
                ..Default::default()
            },
            view: CollateralView {
                account: AccountId(7),
                cash_usdc: cash,
                xyz: 0,
                equity: cash,
                collateral: cash,
                im: 0,
                mm: 0,
                state: AccountState::Healthy,
                debt: 0,
            },
        };
        let mut v = AccountView::new();
        assert!(v.collateral(&view(5, 100)).is_some());
        assert!(v.collateral(&view(4, 50)).is_none());
        let OrderServer::AccountSnapshot { collateral, .. } = v.snapshot(1) else {
            panic!("a snapshot")
        };
        assert_eq!(
            collateral.map(|c| (c.cash.0, c.closed.map(|t| t.realised.0))),
            Some((100, Some(100)))
        );
    }

    /// ADR 0028: each output of a hedged account that moves a leg is one
    /// `position` update of that leg; the snapshot has a row per open leg,
    /// and a matched pair's expiry is a `settled` a leg before both clear.
    #[test]
    fn a_hedged_account_has_a_position_a_leg() {
        use xynthex_core::ledger::{LegSettlement, PositionSide};
        use xynthex_core::lifecycle::ExpiryRecord;
        let mut v = AccountView::new().with_legs(true, []);
        let mut apply = |seq, output, long, short| -> Vec<serde_json::Value> {
            let mut r = rec(seq, output, None);
            r.legs = Some(LegLots { long, short });
            v.apply(&r)
                .iter()
                .map(|f| serde_json::to_value(f).expect("json"))
                .collect()
        };
        let up = apply(1, fill(1, 4, 0), 4, 0);
        assert_eq!(
            up,
            [serde_json::json!({
                "type": "position", "seq": "1", "t": "10", "positionId": "42:long",
                "instrument": 42, "positionSide": "long", "lots": "4",
            })]
        );
        let up = apply(2, fill(2, 4, 0), 4, -4);
        assert_eq!(up.len(), 1);
        assert_eq!(
            (&up[0]["positionId"], &up[0]["lots"]),
            (&"42:short".into(), &"-4".into())
        );
        let OrderServer::AccountSnapshot {
            positions,
            position_mode,
            ..
        } = v.snapshot(1)
        else {
            panic!("a snapshot")
        };
        assert_eq!(position_mode.as_deref(), Some("hedge"));
        assert_eq!(
            positions.iter().map(|p| p.lots.0).collect::<Vec<_>>(),
            [4, -4]
        );
        assert_eq!(v.answer().position_count, 2);
        let price = xynthex_types::Decimal::ONE_HUNDRED;
        let expiry = ExpiryRecord {
            expiry: SimTime(30),
            price,
            samples: 1,
            fixings: vec![price],
            carried: None,
            stale_count: 0,
            legs: [(PositionSide::Long, 4, 80), (PositionSide::Short, -4, -40)]
                .map(|(leg, q, transfer)| LegSettlement {
                    account: AccountId(100),
                    instrument: InstrumentId(42),
                    leg,
                    q,
                    basis: 0,
                    transfer,
                    realised: transfer,
                })
                .to_vec(),
            settlements: vec![xynthex_core::ledger::SettlementRecord {
                seq: Seq(3),
                t: SimTime(30),
                instrument: InstrumentId(42),
                expiry: SimTime(30),
                price,
                rows: Vec::new(),
            }],
        };
        let up = v.apply(&rec(3, VenueOutput::Expiry(expiry), None));
        let told: Vec<_> = up
            .iter()
            .map(|f| serde_json::to_value(f).expect("json"))
            .map(|f| {
                (
                    f["type"].clone(),
                    f["positionSide"].clone(),
                    f["lots"].clone(),
                    f["cash"].clone(),
                )
            })
            .collect();
        let row = |ty: &str, side: &str, lots: &str, cash: Option<&str>| {
            (ty.into(), side.into(), lots.into(), cash.into())
        };
        assert_eq!(
            told,
            [
                row("settled", "long", "4", Some("80")),
                row("settled", "short", "-4", Some("-40")),
                row("position", "long", "0", None),
                row("position", "short", "0", None),
            ]
        );
        assert_eq!(v.answer().position_count, 0);
    }

    /// ADR 0028: a view older than the run's opening shows a hedged
    /// account's carried spot position; a carried derivative is shown by
    /// its legs, whose record follows.
    #[test]
    fn a_hedged_accounts_carried_spot_position_is_shown() {
        use xynthex_core::ledger::CarriedPosition;
        let mut v = AccountView::new().with_legs(true, []);
        let carried = |instrument| {
            VenueOutput::Carried(CarriedPosition {
                account: AccountId(100),
                instrument: InstrumentId(instrument),
                q: 5,
                basis: 0,
            })
        };
        let spot = v.apply(&rec(1, carried(1), None));
        let spot: Vec<_> = spot
            .iter()
            .map(|f| serde_json::to_value(f).expect("json"))
            .collect();
        assert_eq!(spot.len(), 1, "{spot:?}");
        assert_eq!(
            (&spot[0]["type"], &spot[0]["instrument"], &spot[0]["lots"]),
            (&"position".into(), &1.into(), &"5".into())
        );
        let mut perp = rec(2, carried(42), None);
        perp.legs = Some(LegLots { long: 7, short: -2 });
        assert!(v.apply(&perp).is_empty());
        assert_eq!(v.answer().position_count, 1);
    }

    /// ADR 0026: a carried position settled at the run change is one
    /// `settled` update marked `atRunStart` with its symbol, instrument 0,
    /// and no position change; a snapshot keeps it with the same fields.
    #[test]
    fn a_position_settled_at_the_run_change_is_a_settled_row() {
        use xynthex_core::venue::CarrySettled;
        let settled = CarrySettled {
            account: AccountId(100),
            symbol: "XYZ-20270107-1000-C".to_owned(),
            q: 3,
            price: xynthex_types::Decimal::new(10_103, 1),
            cash: 1_030_000,
        };
        let mut view = AccountView::default();
        let frames = view.apply(&rec(1, VenueOutput::CarrySettled(settled), None));
        assert_eq!(frames.len(), 1, "{frames:?}");
        let json = serde_json::to_value(&frames[0]).expect("json");
        assert_eq!(json["type"], "settled", "{json}");
        assert_eq!(json["atRunStart"], "XYZ-20270107-1000-C", "{json}");
        assert_eq!(json["instrument"], 0, "{json}");
        assert_eq!(json["lots"], "3", "{json}");
        assert_eq!(json["cash"], "1030000", "{json}");
        assert_eq!(json["price"], "1010.3", "{json}");
        assert!(view.positions.is_empty());
        let OrderServer::AccountSnapshot { settled, .. } = view.snapshot(0) else {
            panic!("a snapshot")
        };
        assert_eq!(settled.len(), 1);
        assert_eq!(
            settled[0].at_run_start.as_deref(),
            Some("XYZ-20270107-1000-C")
        );
        // An expiry's row has no `atRunStart` on the wire.
        let plain = SettledRow {
            at_run_start: None,
            ..settled[0].clone()
        };
        let json = serde_json::to_value(&plain).expect("json");
        assert!(json.get("atRunStart").is_none(), "{json}");
    }
}
