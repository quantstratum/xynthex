//! The S1 reasons (`docs/design/gateway.md` 12.1) of core outputs as WS
//! carries them: the name, a `subCode` and a short `text` for the suffix
//! (13.1). The mapping itself is the gateway's (`xynthex_gateway::s1`);
//! this module only shapes it for the wire and keeps no copy.

use xynthex_core::outputs::{CancelReject, RejectReason, ReplaceReject};
use xynthex_core::sessions::OpenReject;
use xynthex_gateway::s1;

/// A reason on the wire: S1 name, `subCode`, `text`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reason {
    /// The S1 name.
    pub name: &'static str,
    /// The book's discriminant for `BookRefused`, else 0.
    pub sub_code: u32,
    /// The suffix (`AdmissionOther`, `BookRefused`), else "".
    pub text: String,
}

fn wire(r: s1::Reason, sub_code: u32) -> Reason {
    Reason {
        name: r.name.name(),
        sub_code,
        text: r.suffix.unwrap_or_default(),
    }
}

/// The book's code of a `BookRefused`, else 0.
fn book_code(r: &RejectReason) -> u32 {
    match r {
        RejectReason::Book(b) => u32::from(b.as_u16()),
        _ => 0,
    }
}

/// A new order's reject. One the account's position mode refuses (ADR
/// 0028) has its own name here: this edge, unlike FIX and SBE, can name a
/// leg.
#[must_use]
pub fn reject(r: &RejectReason) -> Reason {
    match r {
        RejectReason::PositionSide => wire(s1::S1::PositionSide.into(), 0),
        _ => wire(r.into(), book_code(r)),
    }
}

/// A replace's reject (a `Book` reject takes the inner reason's name, 12.1).
#[must_use]
pub fn replace(r: &ReplaceReject) -> Reason {
    let code = match r {
        ReplaceReject::Book(inner) => book_code(inner),
        _ => 0,
    };
    wire(r.into(), code)
}

/// A cancel's reject.
#[must_use]
pub fn cancel(r: CancelReject) -> Reason {
    wire(r.into(), 0)
}

/// A refused session open.
#[must_use]
pub fn open(r: OpenReject) -> Reason {
    wire(r.into(), 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use xynthex_core::outputs::AdmissionReject;

    #[test]
    fn names_and_suffixes_come_from_the_gateway() {
        let other = reject(&RejectReason::Admission(AdmissionReject::Other(
            "ReduceOnly",
        )));
        assert_eq!(
            (other.name, other.text.as_str(), other.sub_code),
            ("AdmissionOther", "ReduceOnly", 0)
        );
        assert_eq!(reject(&RejectReason::PositionSide).name, "PositionSide");
        assert_eq!(
            s1::Reason::from(&RejectReason::PositionSide).name.name(),
            "Unsupported",
            "FIX and SBE"
        );
        assert_eq!(cancel(CancelReject::SessionNotOpen).name, "SessionNotOpen");
        assert_eq!(open(OpenReject::UnknownAccount).name, "UnknownAccount");
        assert_eq!(s1::S1::UnknownAccount.number(), 29);
        let reduce = reject(&RejectReason::Admission(AdmissionReject::ReduceOnly));
        assert_eq!(
            (reduce.name, reduce.text.as_str(), reduce.sub_code),
            ("ReduceOnly", "", 0)
        );
        let replace = super::replace(&xynthex_core::outputs::ReplaceReject::Admission(
            AdmissionReject::ReduceOnly,
        ));
        assert_eq!(
            (replace.name, replace.text.as_str(), replace.sub_code),
            ("ReduceOnly", "", 0)
        );
    }
}
