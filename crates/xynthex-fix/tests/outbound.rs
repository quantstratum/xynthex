//! Rendering at the edge: a record whose instrument the
//! catalog lacks is not rendered; a `Replaced` carries the request's ids to
//! the requester only; an edge reject `8` always has a defined `Side`; an
//! unsupported message type is named in the `j`.

use std::collections::BTreeMap;
use xynthex_core::orders::{Owner, PositionSide, Side};
use xynthex_core::outputs::CoreOutput;
use xynthex_core::venue::VenueOutput;
use xynthex_fix::inbound::{EdgeS1, Listed, Rejected, request_ref};
use xynthex_fix::outbound::{UNDISCLOSED_SIDE, render, render_edge_reject};
use xynthex_gateway::reports::{AsOf, OrderStatus, Record};
use xynthex_types::{ClOrdId, Decimal, InstrumentId, Lots, OrderId, SessionId, SimTime, Ticks};

const OWNER: SessionId = SessionId(1);
const SIBLING: SessionId = SessionId(2);
const CASH_DECIMALS: u32 = 6;

fn view() -> BTreeMap<InstrumentId, Listed> {
    BTreeMap::from([(
        InstrumentId(2),
        Listed {
            id: InstrumentId(2),
            symbol: "XYZ-PERP".into(),
            tick: "0.5".parse::<Decimal>().unwrap(),
        },
    )])
}

fn replaced() -> Record {
    Record {
        acct_seq: 4,
        seq: 10,
        index: 0,
        t: SimTime(0),
        output: VenueOutput::Core(CoreOutput::Replaced {
            order: OrderId(9),
            owner: Owner::Session(OWNER),
            price: Ticks(201),
            qty: Lots(3),
        }),
        owner_session: OWNER.0,
        requesting_session: Some(OWNER),
        request_ref: Some(request_ref(Some("12"), Some("11"), None, None)),
        as_of: Some(AsOf {
            order: OrderId(9),
            owner_session: OWNER.0,
            instrument: InstrumentId(2),
            side: Side::Buy,
            leg: None,
            display: None,
            cl_ord_id: ClOrdId(11),
            cum_qty: 0,
            cum_cash: 0,
            leaves: Lots(3),
            status: OrderStatus::New,
        }),
        position_side: None,
        legs: None,
        trigger: None,
        expired: false,
    }
}

/// ADR 0025: a resting order cancelled by the settlement of its
/// instrument's expiry (a core `MassCancel` of the expiry input, marked
/// `expired` by the report store) is unsolicited with tag 58 `Expired`;
/// another mass cancel keeps `MassCancel`.
#[test]
fn a_settlement_cancel_is_named_expired() {
    use xynthex_core::outputs::{CancelReason, Terminal};
    let done = |expired: bool| Record {
        output: VenueOutput::Core(CoreOutput::Done {
            order: OrderId(9),
            terminal: Terminal::Cancelled(CancelReason::MassCancel),
        }),
        requesting_session: None,
        request_ref: None,
        expired,
        ..replaced()
    };
    let r = render(&done(true), &view(), Some(OWNER), CASH_DECIMALS).unwrap();
    assert_eq!(field(&r, 58), Some("Expired"));
    let r = render(&done(false), &view(), Some(OWNER), CASH_DECIMALS).unwrap();
    assert_eq!(field(&r, 58), Some("MassCancel"));
}

/// ADR 0027: the remainder of an order the price band clipped is
/// unsolicited with tag 58 `PriceBand`.
#[test]
fn a_price_band_cancel_is_named_price_band() {
    use xynthex_core::outputs::{CancelReason, Terminal};
    let done = Record {
        output: VenueOutput::Core(CoreOutput::Done {
            order: OrderId(9),
            terminal: Terminal::Cancelled(CancelReason::PriceBand),
        }),
        requesting_session: None,
        request_ref: None,
        expired: false,
        ..replaced()
    };
    let r = render(&done, &view(), Some(OWNER), CASH_DECIMALS).unwrap();
    assert_eq!(field(&r, 58), Some("PriceBand"));
}

/// The reference of a `D` to sell on `leg`.
fn asked(leg: Option<PositionSide>) -> Option<xynthex_gateway::RequestRef> {
    Some(xynthex_gateway::RequestRef {
        leg,
        ..request_ref(Some("12"), None, Some(InstrumentId(2)), Some(Side::Sell))
    })
}

/// ADR 0028: an order the position mode refuses is `PositionSide` when it
/// named its leg (`77`, given back) and `Unsupported` when it named none,
/// as before FIX could. A trigger likewise, with `Invalid`.
#[test]
fn a_refusal_of_the_position_mode_depends_on_the_effect_named() {
    use xynthex_core::outputs::RejectReason;
    use xynthex_core::triggers::{TriggerEvent, TriggerReject};
    for (leg, effect, order, trigger) in [
        (None, None, ("11", "Unsupported"), "Invalid"),
        (
            Some(PositionSide::Short),
            Some("O"),
            ("99", "PositionSide"),
            "PositionSide",
        ),
        (
            Some(PositionSide::Long),
            Some("C"),
            ("99", "PositionSide"),
            "PositionSide",
        ),
    ] {
        let refused = |output| Record {
            output,
            as_of: None,
            request_ref: asked(leg),
            ..replaced()
        };
        let o = refused(VenueOutput::Core(CoreOutput::Rejected {
            owner: Owner::Session(OWNER),
            cl_ord_id: ClOrdId(12),
            reason: RejectReason::PositionSide,
        }));
        let r = render(&o, &view(), Some(OWNER), CASH_DECIMALS).unwrap();
        assert_eq!((r.msg_type, field(&r, 150)), ("8", Some("8")));
        assert_eq!(
            (field(&r, 103), field(&r, 58)),
            (Some(order.0), Some(order.1))
        );
        assert_eq!((field(&r, 54), field(&r, 77)), (Some("2"), effect));
        validate(&r);
        let t = refused(VenueOutput::Trigger(TriggerEvent::Rejected {
            account: xynthex_types::AccountId(1),
            cl_ord_id: ClOrdId(12),
            reason: TriggerReject::PositionSide,
        }));
        let r = render(&t, &view(), Some(OWNER), CASH_DECIMALS).unwrap();
        assert_eq!((field(&r, 58), field(&r, 77)), (Some(trigger), effect));
        validate(&r);
    }
}

/// ADR 0028: the `8` of an order on a leg carries `PositionEffect (77)`
/// right after its `Side`: `O` when the side opens the leg, `C` when it
/// closes it; an order of no leg has none.
#[test]
fn a_report_tells_the_leg() {
    for (side, leg, want) in [
        (Side::Buy, None, None),
        (Side::Buy, Some(PositionSide::Long), Some("O")),
        (Side::Buy, Some(PositionSide::Short), Some("C")),
        (Side::Sell, Some(PositionSide::Short), Some("O")),
        (Side::Sell, Some(PositionSide::Long), Some("C")),
    ] {
        let mut rec = replaced();
        let a = rec.as_of.as_mut().unwrap();
        (a.side, a.leg) = (side, leg);
        let r = render(&rec, &view(), Some(OWNER), CASH_DECIMALS).unwrap();
        assert_eq!(field(&r, 77), want, "{side:?} {leg:?}");
        if want.is_some() {
            let at = r.fields.iter().position(|(t, _)| *t == 54).unwrap();
            assert_eq!(r.fields[at + 1].0, 77);
        }
        validate(&r);
    }
}

/// ADR 0031: the `8` of an iceberg order carries `MaxFloor (111)`.
#[test]
fn a_report_tells_what_an_iceberg_shows() {
    for (display, want) in [(None, None), (Some(Lots(2)), Some("2"))] {
        let mut rec = replaced();
        rec.as_of.as_mut().unwrap().display = display;
        let r = render(&rec, &view(), Some(OWNER), CASH_DECIMALS).unwrap();
        assert_eq!(field(&r, 111), want);
        validate(&r);
    }
}

fn field(r: &xynthex_fix::outbound::Report, tag: u32) -> Option<&str> {
    r.fields
        .iter()
        .find(|(t, _)| *t == tag)
        .map(|(_, v)| v.as_str())
}

/// H1: no guessed tick. Without the instrument in the catalog the record
/// is not rendered (the connection task holds it and retries).
#[test]
fn a_record_on_an_unknown_instrument_is_not_rendered() {
    assert!(render(&replaced(), &BTreeMap::new(), Some(OWNER), CASH_DECIMALS).is_none());
    let r = render(&replaced(), &view(), Some(OWNER), CASH_DECIMALS).unwrap();
    assert_eq!(field(&r, 44), Some("100.5"));
    assert_eq!(field(&r, 55), Some("XYZ-PERP"));
}

/// M1 (12.7, S6 item 1): the request's `ClOrdID` and `OrigClOrdID` go
/// live to the requesting session only; a sibling sees the order's
/// `ClOrdID` and no `OrigClOrdID`; a replay shows the response form.
#[test]
fn a_replaced_carries_the_request_ids_to_the_requester_only() {
    let mine = render(&replaced(), &view(), Some(OWNER), CASH_DECIMALS).unwrap();
    assert_eq!(
        (field(&mine, 11), field(&mine, 41)),
        (Some("12"), Some("11"))
    );
    let sibling = render(&replaced(), &view(), Some(SIBLING), CASH_DECIMALS).unwrap();
    assert_eq!(
        (field(&sibling, 11), field(&sibling, 41)),
        (Some("11"), None)
    );
    let replay = render(&replaced(), &view(), None, CASH_DECIMALS).unwrap();
    assert_eq!(
        (field(&replay, 11), field(&replay, 41)),
        (Some("12"), Some("11"))
    );
}

fn rejected(msg_type: &str, echo: &[(u32, &str)]) -> Rejected {
    Rejected {
        s1: EdgeS1::UnknownInstrument,
        msg_type: msg_type.into(),
        cl_ord_id: Some("5".into()),
        orig_cl_ord_id: None,
        order_id: None,
        echo: echo.iter().map(|(t, v)| (*t, (*v).to_owned())).collect(),
    }
}

/// L2: FIX 4.4 requires `Side` on an `8`: a `D` with none, or with one
/// FIX 4.4 does not define, is answered with `7` (Undisclosed); a defined
/// one is echoed.
#[test]
fn an_edge_reject_8_always_has_a_defined_side() {
    for (echo, side) in [
        (vec![(48, "2"), (22, "8")], UNDISCLOSED_SIDE),
        (vec![(54, "X")], UNDISCLOSED_SIDE),
        (vec![(54, "2")], "2"),
    ] {
        let r = render_edge_reject(&rejected("D", &echo), 1, 3);
        assert_eq!(r.msg_type, "8");
        let sides: Vec<_> = r.fields.iter().filter(|(t, _)| *t == 54).collect();
        assert_eq!(sides.len(), 1, "{echo:?}");
        assert_eq!(sides[0].1, side, "{echo:?}");
    }
}

/// ADR 0028: the `8` of a `D` refused at the edge repeats the
/// `PositionEffect (77)` that named its leg, right after `Side`; no other
/// value, and never on a mass cancel's `r`.
#[test]
fn an_edge_reject_8_repeats_the_leg() {
    for (effect, told) in [("O", true), ("C", true), ("R", false)] {
        let echo = [(48, "2"), (54, "1"), (77, effect)];
        let r = render_edge_reject(&rejected("D", &echo), 1, 3);
        let at = r.fields.iter().position(|(t, _)| *t == 54).unwrap();
        assert_eq!(r.fields[at + 1] == (77, effect.to_owned()), told);
        let r = render_edge_reject(&rejected("q", &echo), 1, 3);
        assert!(r.fields.iter().all(|(t, _)| *t != 77));
    }
}

/// Issue #22: a mass cancel's answer is an `r` to the requester only:
/// `MassCancelResponse (531)` repeats the request type and
/// `TotalAffectedOrders (533)` counts orders and triggers; a refusal is
/// `531 = 0` with the reason. Each validates against the dictionary.
#[test]
fn fix_r_answers_a_mass_cancel() {
    use xynthex_core::orders::MassCancel;
    use xynthex_core::outputs::{CancelReject, MassCancelReport};
    use xynthex_types::AccountId;
    let command = MassCancel {
        owner: Owner::Session(OWNER),
        account: AccountId(3),
        instrument: Some(InstrumentId(2)),
        side: Some(Side::Buy),
        triggers: true,
    };
    let record = |output: CoreOutput| Record {
        requesting_session: Some(OWNER),
        request_ref: Some(request_ref(
            Some("90"),
            None,
            command.instrument,
            command.side,
        )),
        owner_session: OWNER.0,
        ..record_of(VenueOutput::Core(output), None)
    };
    let done = record(CoreOutput::MassCancelled(MassCancelReport {
        command,
        orders: 2,
        triggers: 1,
    }));
    let r = render(&done, &view(), Some(OWNER), CASH_DECIMALS).unwrap();
    assert_eq!(r.msg_type, "r");
    assert_eq!(
        [11, 530, 531, 533, 55, 54].map(|t| field(&r, t)),
        [
            Some("90"),
            Some("1"),
            Some("1"),
            Some("3"),
            Some("XYZ-PERP"),
            Some("1")
        ]
    );
    validate(&r);
    assert!(render(&done, &view(), Some(SIBLING), CASH_DECIMALS).is_none());
    let replayed = render(&done, &view(), None, CASH_DECIMALS).unwrap();
    assert_eq!(field(&replayed, 533), Some("3"));
    let refused = record(CoreOutput::MassCancelRejected {
        command: MassCancel {
            instrument: None,
            ..command
        },
        reason: CancelReject::NotOwner,
    });
    let r = render(&refused, &view(), Some(OWNER), CASH_DECIMALS).unwrap();
    assert_eq!(
        [530, 531, 532, 58].map(|t| field(&r, t)),
        [Some("7"), Some("0"), Some("99"), Some("NotOwner")]
    );
    validate(&r);
    // QA N27: the venue's refusal of an unknown instrument reads as the
    // edge's own: `532` `1`.
    let unknown = record(CoreOutput::MassCancelRejected {
        command,
        reason: CancelReject::UnknownInstrument,
    });
    let r = render(&unknown, &view(), Some(OWNER), CASH_DECIMALS).unwrap();
    assert_eq!(
        [530, 531, 532, 58].map(|t| field(&r, t)),
        [Some("1"), Some("0"), Some("1"), Some("UnknownInstrument")]
    );
    validate(&r);
    // An edge refusal of a `q` is an `r` too, naming its type.
    let mut e = rejected("q", &[(530, "1"), (48, "9"), (22, "8")]);
    e.cl_ord_id = Some("91".into());
    let r = render_edge_reject(&e, OWNER.0, 3);
    assert_eq!(
        [11, 530, 531, 532, 58].map(|t| field(&r, t)),
        [
            Some("91"),
            Some("1"),
            Some("0"),
            Some("1"),
            Some("UnknownInstrument")
        ]
    );
    validate(&r);
}

/// L2: any other type is a `j` naming the real `RefMsgType (372)`.
#[test]
fn an_edge_reject_of_another_type_names_it() {
    let r = render_edge_reject(&rejected("AE", &[]), 1, 3);
    assert_eq!((r.msg_type, field(&r, 372)), ("j", Some("AE")));
}

fn frame(r: &xynthex_fix::outbound::Report) -> Vec<u8> {
    let mut b = format!(
        "35={}\x0149=XYNTHEX\x0156=CLIENTA\x0134=2\x0152=20261112-10:00:00.000\x01",
        r.msg_type
    );
    for (tag, value) in &r.fields {
        b.push_str(&format!("{tag}={value}\x01"));
    }
    let mut out = format!("8=FIX.4.4\x019={}\x01{b}", b.len()).into_bytes();
    let sum: u32 = out.iter().map(|&c| u32::from(c)).sum::<u32>() % 256;
    out.extend_from_slice(format!("10={sum:03}\x01").as_bytes());
    out
}

/// fix_8_required_fields for the XM4-11b messages: each validates against
/// the published dictionary with the validator an IronFix Initiator
/// applies inbound.
fn validate(r: &xynthex_fix::outbound::Report) {
    use ironfix_core::InboundValidator;
    let xml = include_str!("../dict/xynthex-fix44.xml");
    let dict = ironfix_dictionary::Dictionary::from_quickfix_xml(xml).unwrap();
    let bytes = frame(r);
    let raw = ironfix_tagvalue::Decoder::new(&bytes).decode().unwrap();
    if let Err(e) = dict.validate(&raw) {
        panic!("{e:?} in {}", String::from_utf8_lossy(&bytes));
    }
}

fn record_of(output: VenueOutput, position_side: Option<Side>) -> Record {
    Record {
        acct_seq: 7,
        seq: 40,
        index: 2,
        t: SimTime(1_500),
        output,
        owner_session: 0,
        requesting_session: None,
        request_ref: None,
        as_of: None,
        position_side,
        legs: None,
        trigger: None,
        expired: false,
    }
}

/// fix_8_adl (12.6): `ExecType F`, `OrdStatus 2`, `OrderID NONE`, no
/// `LastPx`, the lots, the position after, the gross cash and the mark
/// flag in the ADL fields, the side of the position before the close,
/// `OwnerSession` 0 and `Text AutoDeleverage`.
#[test]
fn fix_8_adl() {
    let fill = xynthex_core::outputs::AdlFill {
        exec: xynthex_types::ExecId {
            seq: xynthex_types::Seq(40),
            index: 2,
        },
        account: xynthex_types::AccountId(3),
        instrument: InstrumentId(2),
        lots: Lots(4),
        position: -6,
        cash: -1_234_567_890_123_456_789_012,
        at_mark: true,
    };
    let r = render(
        &record_of(
            VenueOutput::Core(CoreOutput::AdlClose(fill)),
            Some(Side::Sell),
        ),
        &view(),
        Some(OWNER),
        CASH_DECIMALS,
    )
    .unwrap();
    validate(&r);
    for (tag, value) in [
        (37, "NONE"),
        (150, "F"),
        (39, "2"),
        (54, "2"),
        (32, "4"),
        (20010, "4"),
        (20011, "-6"),
        (20012, "-1234567890123456789012"),
        (20013, "Y"),
        (20006, "0"),
        (58, "AutoDeleverage"),
        (55, "XYZ-PERP"),
    ] {
        assert_eq!(field(&r, tag), Some(value), "tag {tag}");
    }
    assert_eq!(field(&r, 31), None, "no LastPx");
    // Without the side before the close the record is not rendered (the
    // connection task counts it, `FixEdge::adl_without_side`).
    assert!(
        render(
            &record_of(VenueOutput::Core(CoreOutput::AdlClose(fill)), None),
            &view(),
            Some(OWNER),
            CASH_DECIMALS
        )
        .is_none()
    );
}

/// fix_u3_liquidation (12.8): `Started` and `Ended { outcome }` as `U3`,
/// with the account, the status, the outcome's name, `AccountSeq` and the
/// nanosecond `TransactTime`; replayed with `PossResend` and the request.
#[test]
fn fix_u3_liquidation() {
    use xynthex_core::liquidation::{LiquidationRecord, Outcome};
    let ended = record_of(
        VenueOutput::Liquidation(LiquidationRecord::Ended {
            account: xynthex_types::AccountId(3),
            outcome: Outcome::ClosedCovered,
        }),
        None,
    );
    let r = render(&ended, &view(), Some(OWNER), CASH_DECIMALS).unwrap();
    validate(&r);
    assert_eq!(
        (
            r.msg_type,
            field(&r, 1),
            field(&r, 20008),
            field(&r, 20009),
            field(&r, 20002)
        ),
        ("U3", Some("3"), Some("1"), Some("ClosedCovered"), Some("7"))
    );
    assert_eq!(field(&r, 60), Some("19700101-00:00:00.000001500"));
    // QA N35: a pass that left work is a liquidation still started.
    let open = record_of(
        VenueOutput::Liquidation(LiquidationRecord::Ended {
            account: xynthex_types::AccountId(3),
            outcome: Outcome::Open,
        }),
        None,
    );
    let o = render(&open, &view(), Some(OWNER), CASH_DECIMALS).unwrap();
    validate(&o);
    assert_eq!(
        (field(&o, 20008), field(&o, 20009)),
        (Some("0"), Some("Open"))
    );
    let again = xynthex_fix::outbound::replayed(r, "q");
    validate(&again);
    assert_eq!(
        (field(&again, 97), field(&again, 20003)),
        (Some("Y"), Some("q"))
    );
}

/// The `U2` markers (12.8) validate and carry what the client needs to
/// continue: the oldest kept, or `through` and `latest`.
#[test]
fn fix_u2_markers() {
    let gap = xynthex_fix::outbound::gap_marker("q", 5);
    let end = xynthex_fix::outbound::end_marker("q", 9, 12);
    validate(&gap);
    validate(&end);
    assert_eq!(
        (field(&gap, 20005), field(&gap, 20002)),
        (Some("0"), Some("5"))
    );
    assert_eq!(
        (field(&end, 20005), field(&end, 20002), field(&end, 20007)),
        (Some("1"), Some("9"), Some("12"))
    );
}

/// fix_8_liquidation_order (12.6, S3): a venue order (owner session 0) is
/// known by `L<n>` in `ClOrdID`.
#[test]
fn fix_8_liquidation_order() {
    let mut r = replaced();
    if let Some(a) = r.as_of.as_mut() {
        a.owner_session = 0;
    }
    r.owner_session = 0;
    r.requesting_session = None;
    r.request_ref = None;
    let m = render(&r, &view(), Some(OWNER), CASH_DECIMALS).unwrap();
    assert_eq!((field(&m, 11), field(&m, 20006)), (Some("L11"), Some("0")));
}

/// Every liquidation outcome's `LiquidationOutcome` name,
/// pinned.
#[test]
fn every_outcome_has_its_name() {
    use xynthex_core::liquidation::Outcome;
    use xynthex_fix::outbound::outcome_name;
    for (o, name) in [
        (Outcome::Recovered, "Recovered"),
        (Outcome::Open, "Open"),
        (Outcome::Uncovered, "Uncovered"),
        (Outcome::PlanUnavailable, "PlanUnavailable"),
        (Outcome::ClosedCovered, "ClosedCovered"),
        (Outcome::ClosedByAdl, "ClosedByAdl"),
    ] {
        assert_eq!(outcome_name(o), name);
    }
}

/// XM6-20 (gateway.md 12.1 S1 31): a `ReduceOnly` refusal of a new order
/// is an `8` with `OrdRejReason` 99 and `Text ReduceOnly`; of a replace,
/// a `9` with `CxlRejReason` 99 and `Text ReduceOnly`. Both validate.
#[test]
fn fix_reduce_only_reject() {
    use xynthex_core::outputs::{AdmissionReject, RejectReason, ReplaceReject};
    let mut new = replaced();
    new.output = VenueOutput::Core(CoreOutput::Rejected {
        owner: Owner::Session(OWNER),
        cl_ord_id: ClOrdId(11),
        reason: RejectReason::Admission(AdmissionReject::ReduceOnly),
    });
    new.request_ref = Some(request_ref(
        Some("11"),
        None,
        Some(InstrumentId(2)),
        Some(Side::Buy),
    ));
    let r = render(&new, &view(), Some(OWNER), CASH_DECIMALS).unwrap();
    assert_eq!(r.msg_type, "8");
    assert_eq!(
        (field(&r, 103), field(&r, 58)),
        (Some("99"), Some("ReduceOnly"))
    );
    validate(&r);
    let mut rep = replaced();
    rep.output = VenueOutput::Core(CoreOutput::ReplaceRejected {
        owner: Owner::Session(OWNER),
        order: OrderId(9),
        reason: ReplaceReject::Admission(AdmissionReject::ReduceOnly),
    });
    let r = render(&rep, &view(), Some(OWNER), CASH_DECIMALS).unwrap();
    assert_eq!(r.msg_type, "9");
    assert_eq!(
        (field(&r, 102), field(&r, 58)),
        (Some("99"), Some("ReduceOnly"))
    );
    validate(&r);
}

/// XM8-14: a fill's `ExecutionReport` carries the fee the ledger charged
/// that side as `Commission` (12) in USDC, a rebate negative, with
/// `CommType` (13) `3` (absolute), and validates against the dictionary.
#[test]
fn fix_8_fill_commission() {
    use xynthex_core::outputs::{Fill, Liquidity};
    use xynthex_types::{AccountId, ExecId, Seq, TradeId};
    for (fee, text) in [(5_042_i128, "0.005042"), (-100, "-0.0001"), (0, "0")] {
        let mut r = replaced();
        r.output = VenueOutput::Core(CoreOutput::Fill(Fill {
            exec: ExecId {
                seq: Seq(40),
                index: 2,
            },
            trade: TradeId(9),
            order: OrderId(1),
            account: AccountId(1),
            instrument: InstrumentId(2),
            side: Side::Buy,
            liquidity: Liquidity::Maker,
            price: Ticks(100),
            qty: Lots(1),
            leaves: Lots(0),
            fee,
            leg: None,
        }));
        let m = render(&r, &view(), Some(OWNER), CASH_DECIMALS).expect("a report");
        assert_eq!((field(&m, 12), field(&m, 13)), (Some(text), Some("3")));
        validate(&m);
    }
}

/// XM8-15b, 12.6: every trigger event is an `8` with `OrderID` `T<id>`.
/// `Accepted` is `ExecType 0` with `OrdType`, `StopPx` and
/// `TriggerSource`; `Fired` is `L` with the trigger's `ClOrdID`, which the
/// child order carries, and the clipped quantity in `LeavesQty`;
/// `Cancelled` is `4` with the reason in `Text`; `Deferred` is `D`.
#[test]
fn fix_8_trigger_events() {
    use xynthex_core::triggers::{
        PlaceTrigger, TriggerCancelReason, TriggerChild, TriggerEvent, TriggerId, TriggerOp,
        TriggerSource,
    };
    use xynthex_types::AccountId;
    let p = PlaceTrigger {
        owner: Owner::Session(OWNER),
        account: AccountId(1),
        cl_ord_id: ClOrdId(60),
        instrument: InstrumentId(2),
        side: Side::Sell,
        qty: Lots(5),
        source: TriggerSource::Mark,
        op: TriggerOp::AtOrBelow,
        level: Ticks(180),
        child: TriggerChild::Market,
        reduce_only: true,
        oco: None,
        leg: None,
    };
    let at = |e: TriggerEvent| {
        let mut r = replaced();
        r.output = VenueOutput::Trigger(e);
        r.as_of = None;
        r.requesting_session = None;
        r.request_ref = None;
        r.trigger = Some(xynthex_gateway::reports::OpenTrigger {
            id: TriggerId(3),
            owner_session: OWNER.0,
            trigger: p,
        });
        let out = render(&r, &view(), Some(OWNER), CASH_DECIMALS).expect("an 8");
        validate(&out);
        out
    };
    let r = at(TriggerEvent::Accepted {
        id: TriggerId(3),
        trigger: p,
    });
    for (tag, want) in [
        (37, "T3"),
        (11, "60"),
        (150, "0"),
        (39, "0"),
        (54, "2"),
        (38, "5"),
        (40, "3"),
        (99, "90.0"),
        (18, "E"),
        (20019, "2"),
        (20020, "2"),
        (151, "5"),
    ] {
        assert_eq!(field(&r, tag), Some(want), "Accepted {tag}");
    }
    // No leg, no `PositionEffect (77)`.
    assert_eq!(field(&r, 77), None);
    // No group, no `OcoGroup (20021)`.
    assert_eq!(field(&r, 20021), None);
    let r = at(TriggerEvent::Fired {
        id: TriggerId(3),
        account: p.account,
        child: ClOrdId(60),
        qty: Lots(2),
    });
    assert_eq!(
        (
            field(&r, 150),
            field(&r, 11),
            field(&r, 38),
            field(&r, 151),
            field(&r, 14),
            field(&r, 37)
        ),
        (
            Some("L"),
            Some("60"),
            Some("2"),
            Some("2"),
            Some("0"),
            Some("T3")
        )
    );
    let r = at(TriggerEvent::Cancelled {
        id: TriggerId(3),
        account: p.account,
        reason: TriggerCancelReason::Oco,
    });
    assert_eq!(
        (field(&r, 150), field(&r, 39), field(&r, 58), field(&r, 151)),
        (Some("4"), Some("4"), Some("Oco"), Some("0"))
    );
    let r = at(TriggerEvent::Deferred { id: TriggerId(3) });
    assert_eq!((field(&r, 150), field(&r, 378)), (Some("D"), Some("99")));
    // Issue #23: a grouped trigger's reports carry `OcoGroup (20021)`.
    // On a leg (ADR 0028) they carry its effect: a sell closes the long.
    let grouped = PlaceTrigger {
        oco: Some(9),
        leg: Some(PositionSide::Long),
        ..p
    };
    let mut r = replaced();
    r.output = VenueOutput::Trigger(TriggerEvent::Cancelled {
        id: TriggerId(3),
        account: p.account,
        reason: TriggerCancelReason::Oco,
    });
    r.as_of = None;
    r.requesting_session = None;
    r.request_ref = None;
    r.trigger = Some(xynthex_gateway::reports::OpenTrigger {
        id: TriggerId(3),
        owner_session: OWNER.0,
        trigger: grouped,
    });
    let out = render(&r, &view(), Some(OWNER), CASH_DECIMALS).expect("an 8");
    validate(&out);
    assert_eq!(
        (field(&out, 20021), field(&out, 58)),
        (Some("9"), Some("Oco"))
    );
    assert_eq!(field(&out, 77), Some("C"));
    // A refused `F` on a trigger is a `9` whatever the reason; a refused
    // `D` an `8`.
    use xynthex_core::triggers::TriggerReject;
    for (orig, reason, want) in [
        (Some("60"), TriggerReject::Session, "9"),
        (Some("60"), TriggerReject::NotOwner, "9"),
        (None, TriggerReject::Invalid, "8"),
    ] {
        let mut r = replaced();
        r.output = VenueOutput::Trigger(TriggerEvent::Rejected {
            account: p.account,
            cl_ord_id: ClOrdId(60),
            reason,
        });
        r.as_of = None;
        r.request_ref = Some(request_ref(
            Some("61"),
            orig,
            Some(InstrumentId(2)),
            Some(Side::Sell),
        ));
        let out = render(&r, &view(), Some(OWNER), CASH_DECIMALS).expect("a report");
        validate(&out);
        assert_eq!(out.msg_type, want, "{reason:?}");
    }
    // A cancel refused while the trigger stays open names it and its state.
    let mut r = replaced();
    r.output = VenueOutput::Trigger(TriggerEvent::Rejected {
        account: p.account,
        cl_ord_id: ClOrdId(60),
        reason: TriggerReject::Session,
    });
    r.as_of = None;
    r.request_ref = Some(request_ref(Some("61"), Some("60"), None, None));
    r.trigger = Some(xynthex_gateway::reports::OpenTrigger {
        id: TriggerId(3),
        owner_session: OWNER.0,
        trigger: p,
    });
    let out = render(&r, &view(), Some(OWNER), CASH_DECIMALS).expect("a 9");
    validate(&out);
    assert_eq!(
        (
            out.msg_type,
            field(&out, 37),
            field(&out, 39),
            field(&out, 41)
        ),
        ("9", Some("T3"), Some("0"), Some("60"))
    );
    // A take profit: a buy at or below renders as `J`.
    let mut tp = p;
    tp.side = Side::Buy;
    let mut r = replaced();
    r.output = VenueOutput::Trigger(TriggerEvent::Accepted {
        id: TriggerId(4),
        trigger: tp,
    });
    r.as_of = None;
    r.trigger = Some(xynthex_gateway::reports::OpenTrigger {
        id: TriggerId(4),
        owner_session: OWNER.0,
        trigger: tp,
    });
    let r = render(&r, &view(), Some(OWNER), CASH_DECIMALS).expect("an 8");
    validate(&r);
    assert_eq!((field(&r, 40), field(&r, 20020)), (Some("J"), Some("2")));
    // A limit if touched (a buy at or below with a limit child, WS or SBE)
    // is a `4` with the direction explicit.
    let mut lit = p;
    lit.side = Side::Buy;
    lit.child = TriggerChild::Limit {
        price: Ticks(170),
        tif: xynthex_core::orders::Tif::Gtc,
    };
    let mut r = replaced();
    r.output = VenueOutput::Trigger(TriggerEvent::Accepted {
        id: TriggerId(5),
        trigger: lit,
    });
    r.as_of = None;
    r.trigger = Some(xynthex_gateway::reports::OpenTrigger {
        id: TriggerId(5),
        owner_session: OWNER.0,
        trigger: lit,
    });
    let r = render(&r, &view(), Some(OWNER), CASH_DECIMALS).expect("an 8");
    validate(&r);
    assert_eq!((field(&r, 40), field(&r, 20020)), (Some("4"), Some("2")));
}
