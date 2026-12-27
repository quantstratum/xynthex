use super::*;
use proptest::prelude::*;

/// A toy venue: tick 1, every child fills at once, one tick through the
/// last price in its direction.
#[derive(Debug, Clone, Default)]
struct Host {
    positions: BTreeMap<(AccountId, InstrumentId), i64>,
    price: BTreeMap<InstrumentId, u128>,
    mark: BTreeMap<InstrumentId, Decimal>,
    index: Option<Decimal>,
    halted: BTreeSet<InstrumentId>,
    closed: BTreeSet<SessionId>,
    /// A child whose submission fails the step.
    fail: Option<ClOrdId>,
    log: Vec<String>,
}

impl TriggerHost for Host {
    fn position(
        &self,
        account: AccountId,
        instrument: InstrumentId,
        _leg: Option<PositionSide>,
    ) -> i64 {
        self.positions
            .get(&(account, instrument))
            .copied()
            .unwrap_or(0)
    }
    fn tick(&self, instrument: InstrumentId) -> Option<Decimal> {
        (instrument.0 < 3).then_some(Decimal::ONE)
    }
    fn active(&self, instrument: InstrumentId) -> bool {
        !self.halted.contains(&instrument)
    }
    fn session_open(&self, owner: Owner, _account: AccountId) -> bool {
        !matches!(owner, Owner::Session(s) if self.closed.contains(&s))
    }
    fn value(&self, source: TriggerSource, instrument: InstrumentId) -> Option<Decimal> {
        match source {
            TriggerSource::Mark => self.mark.get(&instrument).copied(),
            TriggerSource::Index => self.index,
            TriggerSource::Last => None,
        }
    }
    fn emit(&mut self, event: TriggerEvent) {
        self.log.push(format!("{event:?}"));
    }
    fn execute(&mut self, order: NewOrder) -> Result<Vec<(InstrumentId, Ticks)>, String> {
        self.log.push(format!("child {order:?}"));
        if self.fail == Some(order.cl_ord_id) {
            return Err("a child output ended the run".to_owned());
        }
        let price = self.price.entry(order.instrument).or_insert(100);
        let q = i64::try_from(order.qty.0).map_err(|e| e.to_string())?;
        let signed = match order.side {
            Side::Buy => {
                *price += 1;
                q
            }
            Side::Sell => {
                *price -= 1;
                -q
            }
        };
        *self
            .positions
            .entry((order.account, order.instrument))
            .or_insert(0) += signed;
        Ok(vec![(order.instrument, Ticks(*price))])
    }
}

fn place(cl: u64, side: Side, source: TriggerSource, op: TriggerOp, level: u128) -> PlaceTrigger {
    PlaceTrigger {
        owner: Owner::Agent(AgentId(1)),
        account: AccountId(1),
        cl_ord_id: ClOrdId(cl),
        instrument: InstrumentId(0),
        side,
        qty: Lots(1),
        source,
        op,
        level: Ticks(level),
        child: TriggerChild::Market,
        reduce_only: false,
        oco: None,
        leg: None,
    }
}

fn put(t: &mut Triggers, p: PlaceTrigger) -> TriggerId {
    match t.command(&TriggerCommand::Place(p), None) {
        TriggerEvent::Accepted { id, .. } => id,
        other => panic!("not accepted: {other:?}"),
    }
}

fn fired(h: &Host) -> Vec<String> {
    h.log
        .iter()
        .filter(|l| l.starts_with("Fired"))
        .cloned()
        .collect()
}

#[test]
fn a_pristine_table_encodes_to_nothing() {
    let t = Triggers::default();
    assert!(t.to_bytes().unwrap().is_empty());
    assert_eq!(Triggers::from_bytes(&[]).unwrap(), t);
    // A table that held a trigger keeps its id counter, so it is not
    // pristine once empty again.
    let mut t = Triggers::default();
    let p = place(1, Side::Sell, TriggerSource::Mark, TriggerOp::AtOrBelow, 95);
    put(&mut t, p);
    t.command(
        &TriggerCommand::Cancel(CancelTrigger {
            owner: p.owner,
            account: p.account,
            cl_ord_id: p.cl_ord_id,
        }),
        None,
    );
    assert!(t.is_empty() && !t.is_pristine());
    let bytes = t.to_bytes().unwrap();
    assert!(!bytes.is_empty());
    assert_eq!(Triggers::from_bytes(&bytes).unwrap(), t);
}

#[test]
fn fires_on_a_mark_crossing_and_not_without_one() {
    let mut t = Triggers::default();
    put(
        &mut t,
        place(1, Side::Sell, TriggerSource::Mark, TriggerOp::AtOrBelow, 95),
    );
    let mut h = Host::default();
    h.mark.insert(InstrumentId(0), Decimal::from(96));
    t.evaluate(&mut h, &[], DEFAULT_CASCADE_CAP).unwrap();
    assert!(fired(&h).is_empty(), "96 is above 95");
    // A trade does not stand in for a mark.
    h.mark.clear();
    t.evaluate(&mut h, &[(InstrumentId(0), Ticks(90))], DEFAULT_CASCADE_CAP)
        .unwrap();
    assert!(fired(&h).is_empty());
    h.mark.insert(InstrumentId(0), Decimal::from(95));
    t.evaluate(&mut h, &[], DEFAULT_CASCADE_CAP).unwrap();
    assert_eq!(fired(&h).len(), 1);
    assert!(t.is_empty());
}

#[test]
fn fires_on_a_last_and_an_index_crossing() {
    let mut t = Triggers::default();
    put(
        &mut t,
        place(1, Side::Buy, TriggerSource::Last, TriggerOp::AtOrAbove, 105),
    );
    put(
        &mut t,
        place(
            2,
            Side::Buy,
            TriggerSource::Index,
            TriggerOp::AtOrAbove,
            110,
        ),
    );
    let mut h = Host::default();
    h.price.insert(InstrumentId(0), 200);
    t.evaluate(
        &mut h,
        &[(InstrumentId(0), Ticks(105))],
        DEFAULT_CASCADE_CAP,
    )
    .unwrap();
    assert_eq!(fired(&h).len(), 1);
    assert!(fired(&h)[0].contains("ClOrdId(1)"));
    h.index = Some(Decimal::from(110));
    t.evaluate(&mut h, &[], DEFAULT_CASCADE_CAP).unwrap();
    assert_eq!(fired(&h).len(), 2);
}

#[test]
fn crossing_order_then_seq_breaks_ties() {
    let mut t = Triggers::default();
    // Falling through 99, 98 and 98 again: 99 first, then the two 98s by id.
    let a = put(
        &mut t,
        place(1, Side::Sell, TriggerSource::Mark, TriggerOp::AtOrBelow, 98),
    );
    let b = put(
        &mut t,
        place(2, Side::Sell, TriggerSource::Mark, TriggerOp::AtOrBelow, 99),
    );
    let c = put(
        &mut t,
        place(3, Side::Sell, TriggerSource::Mark, TriggerOp::AtOrBelow, 98),
    );
    let mut h = Host::default();
    h.price.insert(InstrumentId(0), 1_000);
    h.mark.insert(InstrumentId(0), Decimal::from(90));
    t.evaluate(&mut h, &[], DEFAULT_CASCADE_CAP).unwrap();
    let ids: Vec<String> = [b, a, c].iter().map(|i| format!("id: {i:?}")).collect();
    let got = fired(&h);
    assert_eq!(got.len(), 3);
    for (line, id) in got.iter().zip(&ids) {
        assert!(line.contains(id.as_str()), "{line} vs {id}");
    }
}

#[test]
fn a_cascade_past_the_cap_is_deferred_to_the_next_input() {
    let mut t = Triggers::default();
    // Each buy lifts the last price one tick and fires the next level.
    for (i, level) in (101..=105).enumerate() {
        put(
            &mut t,
            place(
                i as u64 + 1,
                Side::Buy,
                TriggerSource::Last,
                TriggerOp::AtOrAbove,
                level,
            ),
        );
    }
    let mut h = Host::default();
    // The child of 101 trades at 102, which fires 102, whose child trades
    // at 103: past the cap of 2.
    h.price.insert(InstrumentId(0), 101);
    t.evaluate(&mut h, &[(InstrumentId(0), Ticks(101))], 2)
        .unwrap();
    assert_eq!(fired(&h).len(), 2);
    let deferred: Vec<TriggerId> = t.deferred().collect();
    assert_eq!(deferred, vec![TriggerId(3)]);
    assert!(h.log.iter().any(|l| l == "Deferred { id: TriggerId(3) }"));
    // The deferral is state: it survives an encoding.
    let t2 = Triggers::from_bytes(&t.to_bytes().unwrap()).unwrap();
    assert_eq!(t2, t);
    // The next input, with no values of its own, fires it first.
    h.log.clear();
    t.evaluate(&mut h, &[], 2).unwrap();
    assert!(fired(&h)[0].contains("TriggerId(3)"));
    assert_eq!(fired(&h).len(), 2);
}

#[test]
fn reduce_only_is_checked_when_it_fires() {
    let mut t = Triggers::default();
    let mut p = place(1, Side::Sell, TriggerSource::Mark, TriggerOp::AtOrBelow, 95);
    p.reduce_only = true;
    p.qty = Lots(2);
    put(&mut t, p);
    let mut h = Host::default();
    // Flat at the fire: nothing to reduce.
    h.mark.insert(InstrumentId(0), Decimal::from(95));
    t.evaluate(&mut h, &[], DEFAULT_CASCADE_CAP).unwrap();
    assert!(fired(&h).is_empty());
    assert!(h.log[0].contains("ReduceOnly"));
    // Short at the fire: a sell would add to it.
    let mut t = Triggers::default();
    put(&mut t, p);
    h.positions.insert((AccountId(1), InstrumentId(0)), -3);
    h.log.clear();
    t.evaluate(&mut h, &[], DEFAULT_CASCADE_CAP).unwrap();
    assert!(fired(&h).is_empty());
    assert!(h.log[0].contains("ReduceOnly"));
    // Long 2 at the fire: the whole 2 reduces it.
    let mut t = Triggers::default();
    put(&mut t, p);
    h.positions.insert((AccountId(1), InstrumentId(0)), 2);
    h.log.clear();
    t.evaluate(&mut h, &[], DEFAULT_CASCADE_CAP).unwrap();
    assert_eq!(fired(&h).len(), 1);
    assert!(fired(&h)[0].contains("qty: Lots(2)"));
}

#[test]
fn a_reduce_only_child_is_clipped_to_the_position_after_a_partial_close() {
    let mut t = Triggers::default();
    let mut p = place(1, Side::Sell, TriggerSource::Mark, TriggerOp::AtOrBelow, 95);
    p.reduce_only = true;
    p.qty = Lots(5);
    put(&mut t, p);
    let mut h = Host::default();
    // Placed for a long of 5; 3 were closed since: the child sells 2.
    h.positions.insert((AccountId(1), InstrumentId(0)), 2);
    h.mark.insert(InstrumentId(0), Decimal::from(95));
    t.evaluate(&mut h, &[], DEFAULT_CASCADE_CAP).unwrap();
    assert!(fired(&h)[0].contains("qty: Lots(2)"), "{:?}", h.log);
    assert!(
        h.log
            .iter()
            .any(|l| l.starts_with("child") && l.contains("qty: Lots(2)"))
    );
    assert_eq!(h.positions[&(AccountId(1), InstrumentId(0))], 0);
}

#[test]
fn oco_groups_are_per_owner() {
    let mut t = Triggers::default();
    let mut mine = place(
        1,
        Side::Sell,
        TriggerSource::Mark,
        TriggerOp::AtOrAbove,
        110,
    );
    let mut my_sl = place(2, Side::Sell, TriggerSource::Mark, TriggerOp::AtOrBelow, 90);
    mine.oco = Some(1);
    my_sl.oco = Some(1);
    // Another owner of the same account uses group 1 too.
    let mut theirs = place(
        1,
        Side::Sell,
        TriggerSource::Mark,
        TriggerOp::AtOrAbove,
        200,
    );
    let mut their_sl = place(2, Side::Sell, TriggerSource::Mark, TriggerOp::AtOrBelow, 50);
    for q in [&mut theirs, &mut their_sl] {
        q.owner = Owner::Agent(AgentId(2));
        q.oco = Some(1);
    }
    put(&mut t, mine);
    put(&mut t, my_sl);
    let a = put(&mut t, theirs);
    let b = put(&mut t, their_sl);
    let mut h = Host::default();
    h.mark.insert(InstrumentId(0), Decimal::from(111));
    t.evaluate(&mut h, &[], DEFAULT_CASCADE_CAP).unwrap();
    assert_eq!(fired(&h).len(), 1);
    assert_eq!(h.log.iter().filter(|l| l.contains("Oco")).count(), 1);
    let open: Vec<TriggerId> = t.open().map(|(id, _)| id).collect();
    assert_eq!(open, vec![a, b]);
}

#[test]
fn oco_cancels_the_sibling() {
    let mut t = Triggers::default();
    let mut tp = place(
        1,
        Side::Sell,
        TriggerSource::Mark,
        TriggerOp::AtOrAbove,
        110,
    );
    let mut sl = place(2, Side::Sell, TriggerSource::Mark, TriggerOp::AtOrBelow, 90);
    tp.oco = Some(7);
    sl.oco = Some(7);
    put(&mut t, tp);
    let sl_id = put(&mut t, sl);
    let mut h = Host::default();
    h.mark.insert(InstrumentId(0), Decimal::from(111));
    t.evaluate(&mut h, &[], DEFAULT_CASCADE_CAP).unwrap();
    assert_eq!(fired(&h).len(), 1);
    assert!(
        h.log
            .iter()
            .any(|l| l.contains(&format!("{sl_id:?}")) && l.contains("Oco"))
    );
    assert!(t.is_empty());
}

#[test]
fn liquidation_cancels_only_the_accounts_triggers() {
    let mut t = Triggers::default();
    put(
        &mut t,
        place(1, Side::Sell, TriggerSource::Mark, TriggerOp::AtOrBelow, 95),
    );
    let mut other = place(1, Side::Sell, TriggerSource::Mark, TriggerOp::AtOrBelow, 95);
    other.account = AccountId(2);
    other.owner = Owner::Agent(AgentId(2));
    put(&mut t, other);
    let events = t.cancel_account(AccountId(1), TriggerCancelReason::Liquidation);
    assert_eq!(events.len(), 1);
    assert_eq!(t.open().count(), 1);
}

#[test]
fn commands_are_checked() {
    let mut t = Triggers::default();
    let p = place(1, Side::Sell, TriggerSource::Mark, TriggerOp::AtOrBelow, 95);
    put(&mut t, p);
    let reason = |e| match e {
        TriggerEvent::Rejected { reason, .. } => reason,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        reason(t.command(&TriggerCommand::Place(p), None)),
        TriggerReject::DuplicateClOrdId
    );
    let mut zero = p;
    zero.cl_ord_id = ClOrdId(2);
    zero.level = Ticks(0);
    assert_eq!(
        reason(t.command(&TriggerCommand::Place(zero), None)),
        TriggerReject::Invalid
    );
    let cancel = CancelTrigger {
        owner: p.owner,
        account: p.account,
        cl_ord_id: ClOrdId(9),
    };
    assert_eq!(
        reason(t.command(&TriggerCommand::Cancel(cancel), None)),
        TriggerReject::UnknownTrigger
    );
    assert_eq!(
        reason(t.command(
            &TriggerCommand::Place(zero),
            Some(TriggerReject::UnknownAccount)
        )),
        TriggerReject::UnknownAccount
    );
}

#[test]
fn a_level_whose_price_does_not_fit_never_fires_nor_panics() {
    let mut t = Triggers::default();
    let mut p = place(
        1,
        Side::Sell,
        TriggerSource::Mark,
        TriggerOp::AtOrBelow,
        1 << 100,
    );
    p.op = TriggerOp::AtOrBelow;
    put(&mut t, p);
    let mut h = Host::default();
    h.mark.insert(InstrumentId(0), Decimal::from(95));
    t.evaluate(&mut h, &[], DEFAULT_CASCADE_CAP).unwrap();
    assert!(fired(&h).is_empty());
    assert_eq!(price_of(Ticks(1 << 100), Decimal::new(1, 2)), None);
    // `Last` compares in ticks: a huge level is simply above every print.
    let mut t = Triggers::default();
    put(
        &mut t,
        place(
            2,
            Side::Sell,
            TriggerSource::Last,
            TriggerOp::AtOrBelow,
            1 << 100,
        ),
    );
    t.evaluate(&mut h, &[(InstrumentId(0), Ticks(95))], DEFAULT_CASCADE_CAP)
        .unwrap();
    assert_eq!(fired(&h).len(), 1);
}

#[test]
fn last_compares_the_inputs_low_and_high() {
    // One input prints 95 then 101: a stop at or below 96 fires on the
    // low, a take profit at or above 100 on the high.
    let mut t = Triggers::default();
    put(
        &mut t,
        place(1, Side::Sell, TriggerSource::Last, TriggerOp::AtOrBelow, 96),
    );
    put(
        &mut t,
        place(2, Side::Buy, TriggerSource::Last, TriggerOp::AtOrAbove, 100),
    );
    let mut h = Host::default();
    h.price.insert(InstrumentId(0), 1_000);
    let prints = [(InstrumentId(0), Ticks(95)), (InstrumentId(0), Ticks(101))];
    t.evaluate(&mut h, &prints, DEFAULT_CASCADE_CAP).unwrap();
    assert_eq!(fired(&h).len(), 2);
    // At or above fires before at or below on the same instrument.
    assert!(fired(&h)[0].contains("TriggerId(2)"), "{:?}", h.log);
}

#[test]
fn a_halted_instrument_keeps_its_triggers() {
    let mut t = Triggers::default();
    let id = put(
        &mut t,
        place(1, Side::Sell, TriggerSource::Mark, TriggerOp::AtOrBelow, 95),
    );
    let mut h = Host::default();
    h.halted.insert(InstrumentId(0));
    h.mark.insert(InstrumentId(0), Decimal::from(90));
    t.evaluate(&mut h, &[], DEFAULT_CASCADE_CAP).unwrap();
    assert!(h.log.is_empty());
    assert_eq!(t.open().map(|(i, _)| i).collect::<Vec<_>>(), vec![id]);
    h.halted.clear();
    t.evaluate(&mut h, &[], DEFAULT_CASCADE_CAP).unwrap();
    assert_eq!(fired(&h).len(), 1);
}

#[test]
fn a_trigger_of_a_closed_session_is_cancelled_without_a_child() {
    let mut t = Triggers::default();
    let mut p = place(1, Side::Sell, TriggerSource::Mark, TriggerOp::AtOrBelow, 95);
    p.owner = Owner::Session(SessionId(4));
    put(&mut t, p);
    let mut h = Host::default();
    h.closed.insert(SessionId(4));
    h.mark.insert(InstrumentId(0), Decimal::from(90));
    t.evaluate(&mut h, &[], DEFAULT_CASCADE_CAP).unwrap();
    assert_eq!(h.log.len(), 1);
    assert!(h.log[0].contains("SessionClosed"), "{:?}", h.log);
    assert!(t.is_empty());
}

#[test]
fn a_failed_child_stops_the_cascade() {
    let mut t = Triggers::default();
    put(
        &mut t,
        place(1, Side::Sell, TriggerSource::Mark, TriggerOp::AtOrBelow, 95),
    );
    put(
        &mut t,
        place(2, Side::Sell, TriggerSource::Mark, TriggerOp::AtOrBelow, 94),
    );
    let mut h = Host {
        fail: Some(ClOrdId(1)),
        ..Host::default()
    };
    h.mark.insert(InstrumentId(0), Decimal::from(90));
    assert!(t.evaluate(&mut h, &[], DEFAULT_CASCADE_CAP).is_err());
    // The second trigger never fired.
    assert_eq!(fired(&h).len(), 1);
}

#[test]
fn cancels_check_the_owner_and_duplicates_are_per_owner() {
    let mut t = Triggers::default();
    let p = place(1, Side::Sell, TriggerSource::Mark, TriggerOp::AtOrBelow, 95);
    put(&mut t, p);
    // Another owner of the account may use the same client id...
    let mut q = p;
    q.owner = Owner::Session(SessionId(3));
    put(&mut t, q);
    // ...and cannot cancel the agent's trigger by it.
    let cancel = CancelTrigger {
        owner: Owner::Session(SessionId(9)),
        account: p.account,
        cl_ord_id: p.cl_ord_id,
    };
    assert!(matches!(
        t.command(&TriggerCommand::Cancel(cancel), None),
        TriggerEvent::Rejected {
            reason: TriggerReject::NotOwner,
            ..
        }
    ));
    // The session cancels its own.
    let own = CancelTrigger {
        owner: q.owner,
        account: q.account,
        cl_ord_id: q.cl_ord_id,
    };
    assert!(matches!(
        t.command(&TriggerCommand::Cancel(own), None),
        TriggerEvent::Cancelled {
            id: TriggerId(2),
            ..
        }
    ));
    let events = t.cancel_instrument(InstrumentId(0), TriggerCancelReason::Expired);
    assert_eq!(events.len(), 1);
    assert!(t.is_empty());
}

/// One input of the property test.
#[derive(Debug, Clone)]
enum Op {
    Command(TriggerCommand),
    Mark(u32, i64),
    Index(i64),
    Trade(u32, u128),
}

fn op() -> impl Strategy<Value = Op> {
    let side = prop_oneof![Just(Side::Buy), Just(Side::Sell)];
    let source = prop_oneof![
        Just(TriggerSource::Mark),
        Just(TriggerSource::Last),
        Just(TriggerSource::Index)
    ];
    let top = prop_oneof![Just(TriggerOp::AtOrAbove), Just(TriggerOp::AtOrBelow)];
    let placed = (
        1_u32..4,
        1_u64..12,
        0_u32..3,
        side,
        1_u64..4,
        source,
        top,
        94_u128..107,
        any::<bool>(),
        prop::option::of(0_u64..2),
    )
        .prop_map(|(a, cl, i, side, q, source, op, level, ro, oco)| {
            Op::Command(TriggerCommand::Place(PlaceTrigger {
                owner: Owner::Agent(AgentId(a)),
                account: AccountId(a),
                cl_ord_id: ClOrdId(cl),
                instrument: InstrumentId(i),
                side,
                qty: Lots(q),
                source,
                op,
                level: Ticks(level),
                child: TriggerChild::Market,
                reduce_only: ro,
                oco,
                leg: None,
            }))
        });
    let cancelled = (1_u32..4, 1_u64..12).prop_map(|(a, cl)| {
        Op::Command(TriggerCommand::Cancel(CancelTrigger {
            owner: Owner::Agent(AgentId(a)),
            account: AccountId(a),
            cl_ord_id: ClOrdId(cl),
        }))
    });
    prop_oneof![
        4 => placed,
        1 => cancelled,
        2 => (0_u32..3, 94_i64..107).prop_map(|(i, v)| Op::Mark(i, v)),
        1 => (94_i64..107).prop_map(Op::Index),
        2 => (0_u32..3, 94_u128..107).prop_map(|(i, p)| Op::Trade(i, p)),
    ]
}

/// Applies one input as the venue does: its own effect, then the
/// evaluation at its fixed point.
fn apply(t: &mut Triggers, h: &mut Host, op: &Op, cap: u32) {
    h.mark.clear();
    h.index = None;
    let mut trades = Vec::new();
    match op {
        Op::Command(c) => {
            let e = t.command(c, None);
            h.emit(e);
        }
        Op::Mark(i, v) => {
            h.mark.insert(InstrumentId(*i), Decimal::from(*v));
        }
        Op::Index(v) => h.index = Some(Decimal::from(*v)),
        Op::Trade(i, p) => {
            h.price.insert(InstrumentId(*i), *p);
            trades.push((InstrumentId(*i), Ticks(*p)));
        }
    }
    t.evaluate(h, &trades, cap).unwrap();
}

proptest! {
    /// Replay from any snapshot: the table restored from its bytes at any
    /// input, with the rest of the state, fires the same triggers in the
    /// same order, and ends in the same table.
    #[test]
    fn a_replay_from_any_snapshot_fires_the_same(
        ops in prop::collection::vec(op(), 1..60),
        cut in any::<prop::sample::Index>(),
        cap in 1_u32..6,
    ) {
        let mut t = Triggers::default();
        let mut h = Host::default();
        let k = cut.index(ops.len() + 1);
        let mut snapshot = None;
        for (n, o) in ops.iter().enumerate() {
            if n == k {
                snapshot = Some((t.to_bytes().unwrap(), h.clone()));
            }
            apply(&mut t, &mut h, o, cap);
        }
        if k == ops.len() {
            snapshot = Some((t.to_bytes().unwrap(), h.clone()));
        }
        let (bytes, mut h2) = snapshot.unwrap();
        let mut t2 = Triggers::from_bytes(&bytes).unwrap();
        prop_assert_eq!(t2.to_bytes().unwrap(), bytes);
        for o in &ops[k..] {
            apply(&mut t2, &mut h2, o, cap);
        }
        prop_assert_eq!(&h2.log, &h.log);
        prop_assert_eq!(t2.to_bytes().unwrap(), t.to_bytes().unwrap());
        prop_assert_eq!(&t2, &t);
    }
}

/// `Last` widens with a child's trades: the input printed only 100, a
/// stop sell at or below 100 fires and its child prints 99, which crosses
/// a stop at or below 99; nothing printed above 100.
#[test]
fn last_widens_with_the_childs_trades() {
    let mut t = Triggers::default();
    let mut h = Host::default();
    let mut cmd = |p| t.command(&TriggerCommand::Place(p), None);
    cmd(place(
        1,
        Side::Sell,
        TriggerSource::Last,
        TriggerOp::AtOrBelow,
        100,
    ));
    cmd(place(
        2,
        Side::Sell,
        TriggerSource::Last,
        TriggerOp::AtOrBelow,
        99,
    ));
    cmd(place(
        3,
        Side::Buy,
        TriggerSource::Last,
        TriggerOp::AtOrAbove,
        101,
    ));
    h.price.insert(InstrumentId(0), 100);
    t.evaluate(&mut h, &[(InstrumentId(0), Ticks(100))], 64)
        .unwrap();
    let f = fired(&h);
    assert_eq!(f.len(), 2, "{f:?}");
    assert!(f[0].contains("TriggerId(1)") && f[1].contains("TriggerId(2)"));
    assert_eq!(t.open().count(), 1);
}

/// ADR 0028: a trigger's leg shares the byte of its reduce-only flag, so one
/// with no leg keeps its bytes, and every combination decodes to itself.
#[test]
fn a_triggers_leg_shares_the_reduce_only_byte() {
    let plain = place(1, Side::Sell, TriggerSource::Mark, TriggerOp::AtOrBelow, 5);
    let bytes = |p: &PlaceTrigger| {
        let mut out = Vec::new();
        encode_place(p, &mut out).unwrap();
        out
    };
    let base = bytes(&PlaceTrigger {
        reduce_only: false,
        ..plain
    });
    let at = base.len() - 2;
    for (reduce_only, leg, byte) in [
        (false, None, 0),
        (true, None, 1),
        (false, Some(PositionSide::Long), 2),
        (true, Some(PositionSide::Long), 3),
        (false, Some(PositionSide::Short), 4),
        (true, Some(PositionSide::Short), 5),
    ] {
        let p = PlaceTrigger {
            reduce_only,
            leg,
            oco: None,
            ..plain
        };
        let b = bytes(&p);
        assert_eq!((b[at], b.len()), (byte, base.len()));
        assert_eq!(decode_place(&mut Decoder::new(&b)), Ok(p));
    }
    for bad in [6, 7, 8, 128, 255] {
        let mut b = base.clone();
        b[at] = bad;
        assert!(decode_place(&mut Decoder::new(&b)).is_err(), "{bad}");
    }
}
