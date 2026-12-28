//! S1 (gateway.md 12.1): names, numbers and order pinned against the
//! design's table, and every core reason variant has a name.

use xynthex_core::outputs::{
    AdmissionReject, CancelReject, LeafRefusal, RejectReason, ReplaceReject,
};
use xynthex_core::sessions::OpenReject;
use xynthex_gateway::s1::{Reason, S1};

/// The S1 table rows of gateway.md 12.1: `(number, name)`.
fn design_table() -> Vec<(u16, String)> {
    let doc = include_str!("../../../docs/design/gateway.md");
    let start = doc
        .find("**S1. Reject reason names.**")
        .expect("S1 section");
    let end = start + doc[start..].find("**S2.").expect("S2 after S1");
    doc[start..end]
        .lines()
        .filter_map(|l| {
            let cells: Vec<&str> = l.split('|').map(str::trim).collect();
            let n = cells.get(1)?.parse().ok()?;
            Some((n, cells.get(2)?.trim_matches('`').to_owned()))
        })
        .collect()
}

#[test]
fn names_numbers_and_order_match_the_design() {
    let table = design_table();
    let ours: Vec<(u16, String)> = S1::ALL
        .iter()
        .map(|s| (s.number(), s.name().to_owned()))
        .collect();
    assert_eq!(ours, table);
    for (i, s) in S1::ALL.iter().enumerate() {
        assert_eq!(usize::from(s.number()), i, "numbers are dense and ordered");
        assert_eq!(S1::from_number(s.number()), Some(*s));
    }
    assert_eq!(S1::from_number(u16::try_from(S1::ALL.len()).unwrap()), None);
}

/// Golden numbers: append only. A change here is a protocol break.
#[test]
fn golden_numbers() {
    assert_eq!(S1::UnknownInstrument.number(), 0);
    assert_eq!(S1::BookRefused.number(), 12);
    assert_eq!(S1::SessionNotOpen.number(), 17);
    assert_eq!(S1::SessionAccountMismatch.number(), 18);
    assert_eq!(S1::NotExternal.number(), 30);
    assert_eq!(S1::ReduceOnly.number(), 31);
    assert_eq!(S1::PostOnlyWouldCross.number(), 32);
    assert_eq!(S1::ReduceOnlyWouldIncrease.number(), 33);
    assert_eq!(S1::UnknownPosition.number(), 34);
    assert_eq!(S1::PositionSide.number(), 35);
    assert_eq!(S1::InvalidDisplayQty.number(), 36);
}

#[test]
fn every_core_reason_has_its_name() {
    let name = |r: Reason| r.name;
    let cases: [(RejectReason, S1); 19] = [
        (RejectReason::UnknownInstrument, S1::UnknownInstrument),
        (RejectReason::NotActive, S1::NotActive),
        (RejectReason::DuplicateClOrdId, S1::DuplicateClOrdId),
        (RejectReason::QuantityOutOfRange, S1::QuantityOutOfRange),
        (RejectReason::ZeroPrice, S1::ZeroPrice),
        (
            RejectReason::Admission(AdmissionReject::RateLimited),
            S1::RateLimited,
        ),
        (
            RejectReason::Admission(AdmissionReject::InsufficientCollateral),
            S1::InsufficientCollateral,
        ),
        (
            RejectReason::Admission(AdmissionReject::ReduceOnly),
            S1::ReduceOnly,
        ),
        (RejectReason::NoOppositePrice, S1::NoOppositePrice),
        (RejectReason::CollarOverflow, S1::CollarOverflow),
        (RejectReason::OrderIdExhausted, S1::OrderIdExhausted),
        (RejectReason::Leaf(LeafRefusal::NotActive), S1::NotActive),
        (RejectReason::Leaf(LeafRefusal::PriceBand), S1::PriceBand),
        (RejectReason::Leaf(LeafRefusal::Other), S1::LeafRefused),
        (
            RejectReason::SessionAccountMismatch,
            S1::SessionAccountMismatch,
        ),
        (RejectReason::PostOnlyWouldCross, S1::PostOnlyWouldCross),
        (
            RejectReason::ReduceOnlyWouldIncrease,
            S1::ReduceOnlyWouldIncrease,
        ),
        // ADR 0027: the linear price band shares the leaves' name.
        (RejectReason::PriceBand, S1::PriceBand),
        (RejectReason::DisplayQuantity, S1::InvalidDisplayQty),
    ];
    for (r, s) in &cases {
        assert_eq!(name(r.into()), *s, "{r:?}");
    }
    assert_eq!(
        name((&RejectReason::SessionNotOpen).into()),
        S1::SessionNotOpen
    );
    let other = Reason::from(&RejectReason::Admission(AdmissionReject::Other("cap")));
    assert_eq!(other.text(), "AdmissionOther:cap");

    for (r, s) in [
        (ReplaceReject::UnknownOrder, S1::UnknownOrder),
        (ReplaceReject::NotOwner, S1::NotOwner),
        (ReplaceReject::NotActive, S1::NotActive),
        (ReplaceReject::ZeroQuantity, S1::ZeroQuantity),
        (ReplaceReject::QuantityOutOfRange, S1::QuantityOutOfRange),
        (ReplaceReject::ZeroPrice, S1::ZeroPrice),
        (
            ReplaceReject::Admission(AdmissionReject::RateLimited),
            S1::RateLimited,
        ),
        (
            ReplaceReject::Admission(AdmissionReject::ReduceOnly),
            S1::ReduceOnly,
        ),
        (
            ReplaceReject::Book(RejectReason::NoOppositePrice),
            S1::NoOppositePrice,
        ),
        (ReplaceReject::SessionNotOpen, S1::SessionNotOpen),
        (ReplaceReject::PostOnlyWouldCross, S1::PostOnlyWouldCross),
        (
            ReplaceReject::ReduceOnlyWouldIncrease,
            S1::ReduceOnlyWouldIncrease,
        ),
        (ReplaceReject::PriceBand, S1::PriceBand),
        (ReplaceReject::DisplayQuantity, S1::InvalidDisplayQty),
    ] {
        assert_eq!(name((&r).into()), s, "{r:?}");
    }
    for (r, s) in [
        (CancelReject::UnknownOrder, S1::UnknownOrder),
        (CancelReject::NotOwner, S1::NotOwner),
        (CancelReject::SessionNotOpen, S1::SessionNotOpen),
    ] {
        assert_eq!(name(r.into()), s);
    }
    for (r, s) in [
        (OpenReject::UnknownAccount, S1::UnknownAccount),
        (OpenReject::NotExternal, S1::NotExternal),
        (OpenReject::SessionLimit, S1::SessionLimit),
    ] {
        assert_eq!(name(r.into()), s);
    }
    assert_eq!(Reason::plain(S1::RunEnded).text(), "RunEnded");
}

/// The `BookRefused` suffix comes from a pinned table,
/// not the book crate's `Debug` text. Every code of `orderbook-rs` 0.15.2
/// with its number and name; a change in the crate fails here.
#[test]
fn the_book_codes_are_pinned() {
    use orderbook_rs::RejectReason as R;
    use xynthex_gateway::s1::{book_code, book_code_name};
    let pinned = [
        (R::KillSwitchActive, 1, "KillSwitchActive"),
        (R::RiskMaxOpenOrders, 2, "RiskMaxOpenOrders"),
        (R::RiskMaxNotional, 3, "RiskMaxNotional"),
        (R::RiskPriceBand, 4, "RiskPriceBand"),
        (R::PostOnlyWouldCross, 5, "PostOnlyWouldCross"),
        (R::SelfTradePrevention, 6, "SelfTradePrevention"),
        (R::InvalidPrice, 7, "InvalidPrice"),
        (R::InvalidQuantity, 8, "InvalidQuantity"),
        (R::InvalidPriceLevel, 9, "InvalidPriceLevel"),
        (R::OrderSizeOutOfRange, 10, "OrderSizeOutOfRange"),
        (R::MissingUserId, 11, "MissingUserId"),
        (R::DuplicateOrderId, 12, "DuplicateOrderId"),
        (R::InsufficientLiquidity, 13, "InsufficientLiquidity"),
        (
            R::ReserveResidualWouldBeDiscarded,
            14,
            "ReserveResidualWouldBeDiscarded",
        ),
        (R::MatchAborted, 15, "MatchAborted"),
        (R::CapacityExceeded, 16, "CapacityExceeded"),
        (R::CounterExhausted, 17, "CounterExhausted"),
        (R::FeeOverflow, 18, "FeeOverflow"),
        (R::NotionalOverflow, 19, "NotionalOverflow"),
        (R::ModifyRolledBack, 20, "ModifyRolledBack"),
        (R::ModifyOrderLost, 21, "ModifyOrderLost"),
        (R::RiskRejectedAfterTrades, 22, "RiskRejectedAfterTrades"),
        (R::StopOrdersUnsupported, 23, "StopOrdersUnsupported"),
        (R::StopWouldTrigger, 24, "StopWouldTrigger"),
        (R::InvalidStopTerms, 25, "InvalidStopTerms"),
    ];
    for (code, n, name) in pinned {
        assert_eq!((book_code(code), book_code_name(code)), (n, name));
    }
    assert_eq!(book_code_name(R::Other(900)), "Other");
    assert_eq!(
        Reason::from(&RejectReason::Book(R::RiskPriceBand)).text(),
        "BookRefused:RiskPriceBand"
    );
}
