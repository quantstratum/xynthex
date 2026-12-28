//! The inbound fixtures of `docs/design/gateway.md` 12.10 at the edge: each
//! `D`, `F`, `G` to one core command or one edge reject with its S1 name
//! (untaped, so no `AccountSeq`).

use std::collections::BTreeMap;
use xynthex_core::orders::{OrderCommand, OrderFlags, OrderKind, Owner, PositionSide, Side, Tif};
use xynthex_core::triggers::{
    PlaceTrigger, TriggerChild, TriggerCommand, TriggerId, TriggerOp, TriggerSource,
};
use xynthex_fix::inbound::{
    Catalog, EdgeS1, Listed, OwnOrder, OwnOrders, SessionCx, command, ids_of,
};
use xynthex_gateway::reports::SessionCommand;
use xynthex_types::{AccountId, ClOrdId, Decimal, InstrumentId, Lots, OrderId, SessionId, Ticks};

const ACCT: AccountId = AccountId(3);
const SESSION: SessionId = SessionId(7);

fn view() -> BTreeMap<InstrumentId, Listed> {
    let mut v = BTreeMap::new();
    for (id, symbol, tick) in [(0, "XYZ-USDC", "0.01"), (2, "XYZ-PERP", "0.5")] {
        v.insert(
            InstrumentId(id),
            Listed {
                id: InstrumentId(id),
                symbol: symbol.into(),
                tick: tick.parse::<Decimal>().unwrap(),
            },
        );
    }
    v
}

fn msg(fields: &[(u32, &str)]) -> BTreeMap<u32, String> {
    fields.iter().map(|(t, v)| (*t, (*v).to_owned())).collect()
}

fn d(extra: &[(u32, &str)]) -> BTreeMap<u32, String> {
    let mut m = msg(&[
        (11, "42"),
        (48, "2"),
        (22, "8"),
        (54, "1"),
        (38, "10"),
        (40, "2"),
        (44, "100.5"),
    ]);
    for (t, v) in extra {
        if v.is_empty() {
            m.remove(t);
        } else {
            m.insert(*t, (*v).to_owned());
        }
    }
    m
}

fn run_any(
    msg_type: &str,
    m: &BTreeMap<u32, String>,
    orders: &OwnOrders,
) -> Result<SessionCommand, EdgeS1> {
    let cx = SessionCx {
        session: SESSION,
        account: ACCT,
        orders,
    };
    command(msg_type, m, &cx, &view())
        .map(|(c, _)| c)
        .map_err(|r| r.s1)
}

fn run(
    msg_type: &str,
    m: &BTreeMap<u32, String>,
    orders: &OwnOrders,
) -> Result<OrderCommand, EdgeS1> {
    run_any(msg_type, m, orders).map(|c| match c {
        SessionCommand::Order(c) => c,
        other => panic!("an order command: {other:?}"),
    })
}

fn place(c: SessionCommand) -> PlaceTrigger {
    match c {
        SessionCommand::Trigger(TriggerCommand::Place(p)) => p,
        other => panic!("a trigger: {other:?}"),
    }
}

fn new_of(c: OrderCommand) -> xynthex_core::orders::NewOrder {
    match c {
        OrderCommand::New(n) => n,
        other => panic!("{other:?}"),
    }
}

#[test]
fn fix_d_limit_market_ioc_fok() {
    let none = OwnOrders::default();
    let n = new_of(run("D", &d(&[]), &none).unwrap());
    assert_eq!(
        (n.owner, n.account, n.cl_ord_id, n.instrument, n.side, n.qty),
        (
            Owner::Session(SESSION),
            ACCT,
            ClOrdId(42),
            InstrumentId(2),
            Side::Buy,
            Lots(10)
        )
    );
    assert_eq!(
        n.kind,
        OrderKind::Limit {
            price: Ticks(201),
            tif: Tif::Gtc
        }
    );
    let n = new_of(run("D", &d(&[(40, "1"), (44, "")]), &none).unwrap());
    assert_eq!(n.kind, OrderKind::Market);
    for (tif, want) in [("3", Tif::Ioc), ("4", Tif::Fok), ("1", Tif::Gtc)] {
        let n = new_of(run("D", &d(&[(59, tif)]), &none).unwrap());
        assert_eq!(
            n.kind,
            OrderKind::Limit {
                price: Ticks(201),
                tif: want
            }
        );
    }
}

/// Issue #20: `ExecInst (18)` `6` on a plain `D` is post only, for a
/// limit or a market order; with no `6` the order has no flag. Issue #21:
/// `E` is reduce only, alone or with `6`.
#[test]
fn fix_d_exec_inst_6_is_post_only() {
    let none = OwnOrders::default();
    let n = new_of(run("D", &d(&[(18, "6")]), &none).unwrap());
    assert_eq!(n.flags, OrderFlags::POST_ONLY);
    let n = new_of(run("D", &d(&[(18, "E")]), &none).unwrap());
    assert_eq!(n.flags, OrderFlags::REDUCE_ONLY);
    let n = new_of(run("D", &d(&[(18, "6 E")]), &none).unwrap());
    assert_eq!(
        n.flags,
        OrderFlags {
            post_only: true,
            reduce_only: true,
            leg: None,
            display: None,
        }
    );
    let n = new_of(run("D", &d(&[(18, "6"), (40, "1"), (44, "")]), &none).unwrap());
    assert_eq!(
        (n.flags, n.kind),
        (OrderFlags::POST_ONLY, OrderKind::Market)
    );
    let n = new_of(run("D", &d(&[]), &none).unwrap());
    assert_eq!(n.flags, OrderFlags::NONE);
}

/// ADR 0031: `MaxFloor (111)` is what an iceberg order shows at a time; a
/// `G` may restate it, not change it; a trigger takes none.
#[test]
fn fix_d_iceberg() {
    let none = OwnOrders::default();
    let n = new_of(run("D", &d(&[(111, "2")]), &none).unwrap());
    let flags = OrderFlags {
        display: Some(Lots(2)),
        ..OrderFlags::NONE
    };
    assert_eq!(n.flags, flags);
    for bad in ["0", "-1", "1.5", "x"] {
        assert_eq!(
            run("D", &d(&[(111, bad)]), &none).map(|_| ()),
            Err(EdgeS1::InvalidDisplayQty),
            "{bad}"
        );
    }
    let t = d(&[(40, "3"), (99, "90"), (44, ""), (111, "2")]);
    assert_eq!(
        run_any("D", &t, &none).map(|_| ()),
        Err(EdgeS1::Unsupported)
    );
    let mut orders = OwnOrders::default();
    orders.reserve(ClOrdId(42));
    orders.ask(ClOrdId(42), flags);
    orders.accepted(
        ClOrdId(42),
        OwnOrder {
            order: OrderId(900),
            instrument: InstrumentId(2),
            side: Side::Buy,
            leg: None,
        },
    );
    let g = |floor: &[(u32, &str)]| {
        let fields = [&[(11, "43"), (41, "42")], floor].concat();
        run("G", &d(&fields), &orders).map(|_| ())
    };
    assert_eq!((g(&[]), g(&[(111, "2")])), (Ok(()), Ok(())));
    assert_eq!(g(&[(111, "3")]), Err(EdgeS1::Unsupported));
}

/// Issue #22: a `q` with `MassCancelRequestType (530)` `1` cancels the
/// session's own orders and triggers on the instrument it names, `7` all
/// of them; `Side (54)` narrows either. Another type, a missing
/// instrument on `1` or an undefined side is refused at the edge.
#[test]
fn fix_q_is_one_mass_cancel() {
    use xynthex_core::orders::MassCancel;
    let none = OwnOrders::default();
    let q = |extra: &[(u32, &str)]| {
        let mut m = msg(&[(11, "90"), (530, "7"), (60, "20261112-10:00:00.000")]);
        for (t, v) in extra {
            m.insert(*t, (*v).to_owned());
        }
        m
    };
    let all = MassCancel {
        owner: Owner::Session(SESSION),
        account: ACCT,
        instrument: None,
        side: None,
        triggers: true,
    };
    assert_eq!(run("q", &q(&[]), &none), Ok(OrderCommand::MassCancel(all)));
    assert_eq!(
        run(
            "q",
            &q(&[(530, "1"), (48, "2"), (22, "8"), (54, "2")]),
            &none
        ),
        Ok(OrderCommand::MassCancel(MassCancel {
            instrument: Some(InstrumentId(2)),
            side: Some(Side::Sell),
            ..all
        }))
    );
    let cx = SessionCx {
        session: SESSION,
        account: ACCT,
        orders: &none,
    };
    let (_, r) = command("q", &q(&[]), &cx, &view()).unwrap();
    assert_eq!(ids_of(&r), (Some("90".into()), None));
    for (extra, s1) in [
        (vec![(530, "3")], EdgeS1::Unsupported),
        (vec![(530, "1")], EdgeS1::UnknownInstrument),
        (vec![(54, "5")], EdgeS1::Unsupported),
        (vec![(1, "4")], EdgeS1::SessionAccountMismatch),
    ] {
        assert_eq!(run("q", &q(&extra), &none), Err(s1), "{extra:?}");
    }
}

#[test]
fn fix_d_unsupported_kinds() {
    let none = OwnOrders::default();
    for extra in [
        vec![(59, "6")], // GTD
        vec![(59, "0")], // Day
        vec![(40, "K")], // market with leftover as limit
        vec![(54, "5")], // sell short
    ] {
        assert_eq!(
            run("D", &d(&extra), &none),
            Err(EdgeS1::Unsupported),
            "{extra:?}"
        );
    }
}

#[test]
fn fix_d_instrument_identification() {
    let none = OwnOrders::default();
    // By symbol only.
    let n = new_of(run("D", &d(&[(48, ""), (22, ""), (55, "XYZ-PERP")]), &none).unwrap());
    assert_eq!(n.instrument, InstrumentId(2));
    // By id only (fix_d_by_security_id) and both agreeing.
    let n = new_of(run("D", &d(&[(55, "XYZ-PERP")]), &none).unwrap());
    assert_eq!(n.instrument, InstrumentId(2));
    // fix_d_symbol_id_mismatch and fix_d_not_in_feed.
    for extra in [
        vec![(55, "XYZ-USDC")],
        vec![(48, "9")],
        vec![(48, ""), (22, ""), (55, "XYZ-20991231")],
        vec![(22, "4")],
        vec![(48, ""), (22, "")],
    ] {
        assert_eq!(
            run("D", &d(&extra), &none),
            Err(EdgeS1::UnknownInstrument),
            "{extra:?}"
        );
    }
}

#[test]
fn fix_d_field_rejects() {
    let none = OwnOrders::default();
    for (extra, want) in [
        (vec![(11, "0")], EdgeS1::InvalidClOrdId),
        (vec![(11, "abc")], EdgeS1::InvalidClOrdId),
        (vec![(44, "100.25")], EdgeS1::InvalidPrice),
        (vec![(44, "-1")], EdgeS1::InvalidPrice),
        (vec![(38, "0")], EdgeS1::InvalidQuantity),
        (vec![(38, "1.5")], EdgeS1::InvalidQuantity),
        (vec![(1, "4")], EdgeS1::SessionAccountMismatch),
    ] {
        assert_eq!(run("D", &d(&extra), &none), Err(want), "{extra:?}");
    }
    assert!(run("D", &d(&[(1, "3")]), &none).is_ok());
}

fn own() -> OwnOrders {
    let mut m = OwnOrders::default();
    m.accepted(
        ClOrdId(42),
        OwnOrder {
            order: OrderId(900),
            instrument: InstrumentId(2),
            side: Side::Buy,
            leg: None,
        },
    );
    m
}

/// ADR 0028: `PositionEffect (77)` with `Side` names the leg of a `D`, of
/// an order or a trigger; without it there is none. `R`, `F` and any other
/// value are `Unsupported`.
#[test]
fn fix_d_position_effect_names_the_leg() {
    use PositionSide::{Long, Short};
    let none = OwnOrders::default();
    let stop = [(40, "3"), (99, "90"), (44, "")];
    for (side, effect, leg) in [
        ("1", "O", Long),
        ("1", "C", Short),
        ("2", "O", Short),
        ("2", "C", Long),
    ] {
        let named = [(54, side), (77, effect)];
        let n = new_of(run("D", &d(&named), &none).unwrap());
        assert_eq!(n.flags.leg, Some(leg), "{side} {effect}");
        assert!(!n.flags.reduce_only, "closing is not reduce only");
        let m = d(&[&stop[..], &named[..]].concat());
        let p = place(run_any("D", &m, &none).unwrap());
        assert_eq!(p.leg, Some(leg), "a trigger {side} {effect}");
        let cx = SessionCx {
            session: SESSION,
            account: ACCT,
            orders: &none,
        };
        for m in [d(&named), m] {
            let (_, r) = command("D", &m, &cx, &view()).unwrap();
            assert_eq!((r.leg, r.instrument), (Some(leg), Some(InstrumentId(2))));
        }
    }
    assert_eq!(new_of(run("D", &d(&[]), &none).unwrap()).flags.leg, None);
    assert_eq!(place(run_any("D", &d(&stop), &none).unwrap()).leg, None);
    for effect in ["R", "F", "X"] {
        let named = [(77, effect)];
        assert_eq!(run("D", &d(&named), &none), Err(EdgeS1::Unsupported));
        let m = d(&[&stop[..], &named[..]].concat());
        assert_eq!(run_any("D", &m, &none), Err(EdgeS1::Unsupported));
    }
}

/// ADR 0028: a `G` cannot move an order to the other leg: a `77` that
/// names another than the order's is `Unsupported`; its own, or none, is
/// taken.
#[test]
fn fix_g_cannot_change_the_leg() {
    let ask = |leg: Option<PositionSide>, effect: Option<&str>| {
        let mut orders = OwnOrders::default();
        orders.accepted(
            ClOrdId(42),
            OwnOrder {
                order: OrderId(900),
                instrument: InstrumentId(2),
                side: Side::Buy,
                leg,
            },
        );
        let mut g = d(&[(11, "43"), (41, "42")]);
        if let Some(e) = effect {
            g.insert(77, e.into());
        }
        run("G", &g, &orders).map(|_| ())
    };
    let long = Some(PositionSide::Long);
    assert_eq!(ask(long, None), Ok(()));
    assert_eq!(ask(long, Some("O")), Ok(()));
    assert_eq!(ask(long, Some("C")), Err(EdgeS1::Unsupported));
    assert_eq!(ask(None, None), Ok(()));
    assert_eq!(ask(None, Some("O")), Err(EdgeS1::Unsupported));
}

#[test]
fn fix_f_by_origclordid_orderid_and_unknown_ref() {
    let orders = own();
    let f = msg(&[(11, "43"), (41, "42"), (48, "2"), (22, "8"), (54, "1")]);
    match run("F", &f, &orders).unwrap() {
        OrderCommand::Cancel(c) => {
            assert_eq!((c.owner, c.order), (Owner::Session(SESSION), OrderId(900)))
        }
        other => panic!("{other:?}"),
    }
    // By OrderID: used as is, even for another session's order (12.7).
    let f = msg(&[(11, "44"), (37, "12345"), (48, "2"), (22, "8"), (54, "1")]);
    match run("F", &f, &orders).unwrap() {
        OrderCommand::Cancel(c) => assert_eq!(c.order, OrderId(12345)),
        other => panic!("{other:?}"),
    }
    let f = msg(&[(11, "45"), (41, "99"), (48, "2"), (22, "8"), (54, "1")]);
    assert_eq!(run("F", &f, &orders), Err(EdgeS1::UnknownOrderRef));
    // The request reference keeps the FIX ids.
    let cx = SessionCx {
        session: SESSION,
        account: ACCT,
        orders: &orders,
    };
    let f = msg(&[(11, "43"), (41, "42"), (48, "2"), (22, "8"), (54, "1")]);
    let (_, r) = command("F", &f, &cx, &view()).unwrap();
    assert_eq!(ids_of(&r), (Some("43".into()), Some("42".into())));
}

#[test]
fn fix_g_replace_and_change_side() {
    let orders = own();
    let g = msg(&[
        (11, "46"),
        (41, "42"),
        (48, "2"),
        (22, "8"),
        (54, "1"),
        (40, "2"),
        (44, "101"),
        (38, "7"),
    ]);
    match run("G", &g, &orders).unwrap() {
        OrderCommand::Replace(r) => {
            assert_eq!(
                (r.order, r.price, r.qty),
                (OrderId(900), Ticks(202), Lots(7))
            );
        }
        other => panic!("{other:?}"),
    }
    for (t, v) in [(54, "2"), (48, "0"), (40, "1"), (59, "3")] {
        let mut g2 = g.clone();
        g2.insert(t, v.into());
        assert_eq!(run("G", &g2, &orders), Err(EdgeS1::Unsupported), "{t}={v}");
    }
}

/// QA P26: a `D` (an order or a trigger) or a `G` with a field that would
/// change its execution, and that the venue does not apply, is refused.
#[test]
fn fix_d_and_g_refuse_the_fields_they_do_not_apply() {
    let (none, orders) = (OwnOrders::default(), own());
    let stop = [(40, "3"), (99, "90"), (44, "")];
    let g = [(11, "43"), (41, "42")];
    for (field, taken) in [
        ((110, "5"), false),
        ((126, "20270101-00:00:00"), false),
        ((152, "100"), false),
        ((168, "20270101-00:00:00"), false),
        ((210, "5"), false),
        ((211, "1"), false),
        ((388, "0"), false),
        ((389, "1"), false),
        ((432, "20270101"), false),
        ((516, "10"), false),
        ((847, "1"), false),
        ((849, "10"), false),
        ((423, "1"), false),
        ((423, "2"), true),
        ((854, "2"), false),
        ((854, "1"), true),
        ((15, "EUR"), false),
        ((15, "USDC"), true),
        ((18, "G"), false),
        ((21, "1"), true),
        ((58, "a note"), true),
    ] {
        let want = if taken {
            Ok(())
        } else {
            Err(EdgeS1::Unsupported)
        };
        assert_eq!(
            run("D", &d(&[field]), &none).map(|_| ()),
            want,
            "D {field:?}"
        );
        let t = d(&[&stop[..], &[field]].concat());
        assert_eq!(
            run_any("D", &t, &none).map(|_| ()),
            want,
            "trigger {field:?}"
        );
        let r = d(&[&g[..], &[field]].concat());
        assert_eq!(run("G", &r, &orders).map(|_| ()), want, "G {field:?}");
    }
}

/// QA P26: an `ExecInst (18)` on a `G` restates the order's flags; one the
/// order does not have is refused. A trigger's child keeps the trigger's.
#[test]
fn fix_g_cannot_add_a_flag() {
    let own = OwnOrder {
        order: OrderId(900),
        instrument: InstrumentId(2),
        side: Side::Buy,
        leg: None,
    };
    let g = |orders: &OwnOrders, inst: &str| {
        run("G", &d(&[(11, "43"), (41, "42"), (18, inst)]), orders).map(|_| ())
    };
    let refused = Err(EdgeS1::Unsupported);
    for (flags, six, e) in [
        (OrderFlags::NONE, refused, refused),
        (OrderFlags::POST_ONLY, Ok(()), refused),
        (OrderFlags::REDUCE_ONLY, refused, Ok(())),
    ] {
        let mut orders = OwnOrders::default();
        orders.reserve(ClOrdId(42));
        orders.ask(ClOrdId(42), flags);
        orders.accepted(ClOrdId(42), own);
        orders.release(&ClOrdId(42));
        assert_eq!((g(&orders, "6"), g(&orders, "E")), (six, e), "{flags:?}");
        assert_eq!(g(&orders, ""), Ok(()));
        orders.done(own.order);
        assert_eq!(orders.flags_of(own.order), None);
    }
    let mut orders = OwnOrders::default();
    orders.reserve(ClOrdId(42));
    orders.ask(ClOrdId(42), OrderFlags::REDUCE_ONLY);
    orders.trigger_accepted(ClOrdId(42), TriggerId(7));
    orders.release(&ClOrdId(42));
    orders.trigger_ended(TriggerId(7));
    orders.accepted(ClOrdId(42), own);
    assert_eq!((g(&orders, "6"), g(&orders, "E")), (refused, Ok(())));
}

#[test]
fn the_catalog_by_symbol() {
    assert_eq!(
        view().by_symbol("XYZ-USDC").map(|l| l.id),
        Some(InstrumentId(0))
    );
}

/// 12.4, XM8-15b decision (a): `OrdType` 3 and 4 trigger toward the side
/// (a buy at or above `StopPx`, a sell at or below), `J` (take profit) the
/// other way; 3 and J have a market child, 4 a limit at `Price`;
/// `TriggerSource (20019)` defaults to last; `ExecInst E` is reduce only.
#[test]
fn fix_d_stop_stop_limit_and_take_profit_are_triggers() {
    let orders = OwnOrders::default();
    let stop = |ord_type: &str, side: &str, extra: &[(u32, &str)]| {
        let mut m = d(&[(40, ord_type), (54, side), (99, "90"), (44, "")]);
        for (t, v) in extra {
            m.insert(*t, (*v).to_owned());
        }
        run_any("D", &m, &orders)
    };
    let p = place(stop("3", "1", &[]).unwrap());
    assert_eq!(
        (p.op, p.child, p.source, p.level, p.reduce_only, p.oco),
        (
            TriggerOp::AtOrAbove,
            TriggerChild::Market,
            TriggerSource::Last,
            Ticks(180),
            false,
            None
        )
    );
    assert_eq!(
        (p.owner, p.account, p.cl_ord_id, p.qty),
        (Owner::Session(SESSION), ACCT, ClOrdId(42), Lots(10))
    );
    assert_eq!(place(stop("3", "2", &[]).unwrap()).op, TriggerOp::AtOrBelow);
    assert_eq!(place(stop("J", "1", &[]).unwrap()).op, TriggerOp::AtOrBelow);
    assert_eq!(place(stop("J", "2", &[]).unwrap()).op, TriggerOp::AtOrAbove);
    let p = place(
        stop(
            "4",
            "2",
            &[(44, "89.5"), (59, "3"), (20019, "2"), (18, "E")],
        )
        .unwrap(),
    );
    assert_eq!(
        (p.op, p.child, p.source, p.reduce_only),
        (
            TriggerOp::AtOrBelow,
            TriggerChild::Limit {
                price: Ticks(179),
                tif: Tif::Ioc
            },
            TriggerSource::Mark,
            true
        )
    );
    assert_eq!(
        place(stop("3", "1", &[(20019, "3")]).unwrap()).source,
        TriggerSource::Index
    );
    // Refusals: no or off-tick `StopPx`, a price on a market child, none on
    // a stop limit, an unknown source, an `ExecInst` other than `E`.
    assert_eq!(stop("3", "1", &[(99, "90.2")]), Err(EdgeS1::InvalidPrice));
    let mut no_level = d(&[(40, "3"), (44, "")]);
    no_level.remove(&99);
    assert_eq!(run_any("D", &no_level, &orders), Err(EdgeS1::InvalidPrice));
    assert_eq!(stop("J", "1", &[(44, "100")]), Err(EdgeS1::InvalidPrice));
    assert_eq!(stop("4", "1", &[]), Err(EdgeS1::InvalidPrice));
    assert_eq!(stop("3", "1", &[(20019, "4")]), Err(EdgeS1::Unsupported));
    assert_eq!(stop("3", "1", &[(18, "6")]), Err(EdgeS1::Unsupported));
    assert_eq!(stop("3", "1", &[(59, "3")]), Err(EdgeS1::Unsupported));
}

/// Issue #23: `OcoGroup (20021)` on a trigger `D` is its OCO group; `0`
/// is none; a value that is not a `u64` in decimal is `Unsupported`, and
/// so is a group on a plain order.
#[test]
fn fix_d_oco_group_on_a_trigger() {
    let orders = OwnOrders::default();
    let tp = |group: &str| {
        run_any(
            "D",
            &d(&[(40, "J"), (54, "2"), (99, "150"), (44, ""), (20021, group)]),
            &orders,
        )
    };
    assert_eq!(place(tp("9").unwrap()).oco, Some(9));
    assert_eq!(
        place(tp("18446744073709551615").unwrap()).oco,
        Some(u64::MAX)
    );
    assert_eq!(place(tp("0").unwrap()).oco, None);
    for bad in ["-1", "x", "1.5", "18446744073709551616"] {
        assert_eq!(tp(bad), Err(EdgeS1::Unsupported), "{bad}");
    }
    assert_eq!(
        run("D", &d(&[(20021, "9")]), &orders),
        Err(EdgeS1::Unsupported)
    );
}

/// An `F` naming one of the session's open triggers, by `OrigClOrdID` or
/// by `OrderID` `T<id>`, cancels the trigger; a `T` id the session does
/// not hold is `UnknownOrderRef`; a `D` reusing an open trigger's name is
/// `DuplicateClOrdId`.
#[test]
fn fix_f_cancels_a_trigger_by_name_or_t_id() {
    let mut orders = OwnOrders::default();
    orders.trigger_accepted(ClOrdId(50), TriggerId(4));
    let cancelled = |c: SessionCommand| match c {
        SessionCommand::Trigger(TriggerCommand::Cancel(c)) => c.cl_ord_id,
        other => panic!("a trigger cancel: {other:?}"),
    };
    let f = msg(&[(11, "51"), (41, "50"), (48, "2"), (22, "8"), (54, "1")]);
    assert_eq!(cancelled(run_any("F", &f, &orders).unwrap()), ClOrdId(50));
    let f = msg(&[(11, "52"), (37, "T4"), (48, "2"), (22, "8"), (54, "1")]);
    assert_eq!(cancelled(run_any("F", &f, &orders).unwrap()), ClOrdId(50));
    let f = msg(&[(11, "53"), (37, "T9"), (48, "2"), (22, "8"), (54, "1")]);
    assert_eq!(run_any("F", &f, &orders), Err(EdgeS1::UnknownOrderRef));
    // A `G` naming it either way is Unsupported, not an unknown order (QA P13).
    let g = |name: (u32, &str), typ: &str| {
        let m = msg(&[
            (11, "55"),
            name,
            (48, "2"),
            (22, "8"),
            (54, "1"),
            (40, typ),
            (44, "101"),
            (38, "7"),
        ]);
        run_any("G", &m, &orders)
    };
    for name in [(41, "50"), (37, "T4")] {
        for typ in ["2", "3"] {
            assert_eq!(g(name, typ), Err(EdgeS1::Unsupported), "{name:?} {typ}");
        }
    }
    assert_eq!(g((37, "T9"), "2"), Err(EdgeS1::UnknownOrderRef));
    let again = d(&[(11, "50"), (40, "3"), (99, "90"), (44, "")]);
    assert_eq!(run_any("D", &again, &orders), Err(EdgeS1::DuplicateClOrdId));
    // A plain limit `D` reusing it too, at the edge.
    assert_eq!(
        run_any("D", &d(&[(11, "50")]), &orders),
        Err(EdgeS1::DuplicateClOrdId)
    );
    orders.trigger_ended(TriggerId(4));
    let f = msg(&[(11, "54"), (41, "50"), (48, "2"), (22, "8"), (54, "1")]);
    assert_eq!(run_any("F", &f, &orders), Err(EdgeS1::UnknownOrderRef));
}
