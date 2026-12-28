//! A stable `xenc` encoding of the venue's outputs and of a listing, so tape
//! hashes do not depend on `Debug` formatting (CORE 10.1).
//!
//! Outputs are only hashed, so there is encoding and no decoding. Every
//! enum has explicit tags: a new variant takes a new tag. The text of
//! [`VenueOutput::Fatal`] comes from the core's `Display` of an error.

use crate::run_files::{Entry, close_reason_tag, encode_fees, encode_owner};
use xynthex_core::book_vol::{Fallback, VolBranch, VolEvent};
use xynthex_core::calendar::Rule;
use xynthex_core::funding::FundingRecord;
use xynthex_core::ledger::collateral::{AccountState, CollateralView};
use xynthex_core::ledger::{self, CcpFlow, LedgerInput, SettlementRecord};
use xynthex_core::lifecycle::ExpiryRecord;
use xynthex_core::liquidation::{LiquidationRecord, Outcome};
use xynthex_core::orders::Side;
use xynthex_core::outputs::{
    AdmissionReject, CancelReason, CancelReject, CoreOutput, FatalReason, Fill, LeafRefusal,
    LevelDelta, Liquidity, RejectReason, ReplaceReject, Terminal, Trade,
};
use xynthex_core::reference::{
    Fixing, ForwardRule, IndexEvent, MarkBranch, MarkEvent, MarkForward,
};
use xynthex_core::roll::{Listed as RollListed, RollRecord};
use xynthex_core::sessions::OpenReject;
use xynthex_core::venue::{PositionModeReject, VenueOutput};
use xynthex_types::xenc::{Encode, XencError};
use xynthex_types::{InstrumentKind, OptionRight, Ticks, ValidatedSpec};

use xynthex_core::triggers::TriggerEvent;

type Out<'a> = &'a mut Vec<u8>;
type R = Result<(), XencError>;

fn tag(out: Out<'_>, t: u8) -> R {
    t.encode(out)
}

fn side(s: Side, out: Out<'_>) -> R {
    tag(out, matches!(s, Side::Sell).into())
}

fn book(r: orderbook_rs::RejectReason, out: Out<'_>) -> R {
    r.as_u16().encode(out)
}

fn leaf(l: LeafRefusal, out: Out<'_>) -> R {
    tag(
        out,
        match l {
            LeafRefusal::NotActive => 0,
            LeafRefusal::PriceBand => 1,
            LeafRefusal::Other => 2,
        },
    )
}

fn admission(a: &AdmissionReject, out: Out<'_>) -> R {
    match a {
        AdmissionReject::RateLimited => tag(out, 0),
        AdmissionReject::InsufficientCollateral => tag(out, 1),
        AdmissionReject::ReduceOnly => tag(out, 3),
        AdmissionReject::Other(text) => {
            tag(out, 2)?;
            (*text).encode(out)
        }
    }
}

fn reject(r: &RejectReason, out: Out<'_>) -> R {
    match r {
        RejectReason::UnknownInstrument => tag(out, 0),
        RejectReason::NotActive => tag(out, 1),
        RejectReason::DuplicateClOrdId => tag(out, 2),
        RejectReason::QuantityOutOfRange => tag(out, 3),
        RejectReason::ZeroPrice => tag(out, 4),
        RejectReason::Admission(a) => {
            tag(out, 5)?;
            admission(a, out)
        }
        RejectReason::NoOppositePrice => tag(out, 6),
        RejectReason::CollarOverflow => tag(out, 7),
        RejectReason::OrderIdExhausted => tag(out, 8),
        RejectReason::Book(b) => {
            tag(out, 9)?;
            book(*b, out)
        }
        RejectReason::Leaf(l) => {
            tag(out, 10)?;
            leaf(*l, out)
        }
        RejectReason::SessionNotOpen => tag(out, 11),
        RejectReason::SessionAccountMismatch => tag(out, 12),
        RejectReason::PostOnlyWouldCross => tag(out, 13),
        RejectReason::ReduceOnlyWouldIncrease => tag(out, 14),
        RejectReason::PriceBand => tag(out, 15),
        RejectReason::PositionSide => tag(out, 16),
        RejectReason::DisplayQuantity => tag(out, 17),
    }
}

fn replace_reject(r: &ReplaceReject, out: Out<'_>) -> R {
    match r {
        ReplaceReject::UnknownOrder => tag(out, 0),
        ReplaceReject::NotOwner => tag(out, 1),
        ReplaceReject::NotActive => tag(out, 2),
        ReplaceReject::ZeroQuantity => tag(out, 3),
        ReplaceReject::QuantityOutOfRange => tag(out, 4),
        ReplaceReject::ZeroPrice => tag(out, 5),
        ReplaceReject::Admission(a) => {
            tag(out, 6)?;
            admission(a, out)
        }
        ReplaceReject::Book(r) => {
            tag(out, 7)?;
            reject(r, out)
        }
        ReplaceReject::SessionNotOpen => tag(out, 8),
        ReplaceReject::PostOnlyWouldCross => tag(out, 9),
        ReplaceReject::ReduceOnlyWouldIncrease => tag(out, 10),
        ReplaceReject::PriceBand => tag(out, 11),
        ReplaceReject::DisplayQuantity => tag(out, 12),
    }
}

fn terminal(t: Terminal, out: Out<'_>) -> R {
    match t {
        Terminal::Filled => tag(out, 0),
        Terminal::Cancelled(c) => {
            tag(out, 1)?;
            tag(
                out,
                match c {
                    CancelReason::Requested => 0,
                    CancelReason::IocRemainder => 1,
                    CancelReason::EngineAbort => 2,
                    CancelReason::ResidualRefused => 3,
                    CancelReason::SelfTradePrevention => 4,
                    CancelReason::MassCancel => 5,
                    CancelReason::ReplaceRejected => 6,
                    CancelReason::Liquidation => 7,
                    CancelReason::AutoDeleverage => 8,
                    CancelReason::SessionClose => 9,
                    CancelReason::ReduceOnly => 10,
                    CancelReason::PriceBand => 11,
                },
            )
        }
    }
}

/// `f.fee` is left out on purpose (XM8-14): it is the ledger's fee of the
/// fill, a function of the `ledger::Fill` the postings already hash, so
/// adding it to the wire moves no output hash and no golden.
fn fill(f: &Fill, out: Out<'_>) -> R {
    f.exec.encode(out)?;
    f.trade.encode(out)?;
    f.order.encode(out)?;
    f.account.encode(out)?;
    f.instrument.encode(out)?;
    side(f.side, out)?;
    tag(out, matches!(f.liquidity, Liquidity::Taker).into())?;
    f.price.encode(out)?;
    f.qty.encode(out)?;
    f.leaves.encode(out)
}

fn trade(t: &Trade, out: Out<'_>) -> R {
    t.id.encode(out)?;
    t.instrument.encode(out)?;
    t.price.encode(out)?;
    t.qty.encode(out)?;
    side(t.taker_side, out)?;
    t.maker.encode(out)?;
    t.taker.encode(out)
}

fn level(l: &LevelDelta, out: Out<'_>) -> R {
    l.instrument.encode(out)?;
    side(l.side, out)?;
    l.price.encode(out)?;
    l.qty.encode(out)
}

fn fatal(f: &FatalReason, out: Out<'_>) -> R {
    match f {
        FatalReason::LedgerRefused(id) => {
            tag(out, 0)?;
            id.encode(out)
        }
        FatalReason::TradeResultCount { seen } => {
            tag(out, 1)?;
            seen.encode(out)
        }
        FatalReason::UnmappedErrorAfterFills(b) => {
            tag(out, 2)?;
            book(*b, out)
        }
        FatalReason::ForeignBookId => tag(out, 3),
        FatalReason::TableMismatch(o) => {
            tag(out, 4)?;
            o.encode(out)
        }
        FatalReason::Exhausted(what) => {
            tag(out, 5)?;
            (*what).encode(out)
        }
        FatalReason::BookQuery(b) => {
            tag(out, 6)?;
            book(*b, out)
        }
        FatalReason::CaptureMismatch(o) => {
            tag(out, 7)?;
            o.encode(out)
        }
        FatalReason::UnmappedLeafErrorAfterFills(l) => {
            tag(out, 8)?;
            leaf(*l, out)
        }
        FatalReason::DuplicateOrderId(o) => {
            tag(out, 9)?;
            o.encode(out)
        }
        FatalReason::Released(i) => {
            tag(out, 10)?;
            i.encode(out)
        }
    }
}

fn core(o: &CoreOutput, out: Out<'_>) -> R {
    match o {
        CoreOutput::Posting(e) => {
            tag(out, 0)?;
            Entry(e).encode(out)
        }
        CoreOutput::Accepted {
            order,
            owner,
            cl_ord_id,
            instrument,
            limit,
            // Derived from the order's own record, as a fill's fee.
            side: _,
            qty: _,
            display: _,
        } => {
            tag(out, 1)?;
            order.encode(out)?;
            encode_owner(*owner, out)?;
            cl_ord_id.encode(out)?;
            instrument.encode(out)?;
            limit.encode(out)
        }
        CoreOutput::Rejected {
            owner,
            cl_ord_id,
            reason,
        } => {
            tag(out, 2)?;
            encode_owner(*owner, out)?;
            cl_ord_id.encode(out)?;
            reject(reason, out)
        }
        CoreOutput::Replaced {
            order,
            owner,
            price,
            qty,
        } => {
            tag(out, 3)?;
            order.encode(out)?;
            encode_owner(*owner, out)?;
            price.encode(out)?;
            qty.encode(out)
        }
        CoreOutput::ReplaceRejected {
            owner,
            order,
            reason,
        } => {
            tag(out, 4)?;
            encode_owner(*owner, out)?;
            order.encode(out)?;
            replace_reject(reason, out)
        }
        CoreOutput::CancelRejected {
            owner,
            order,
            reason,
        } => {
            tag(out, 5)?;
            encode_owner(*owner, out)?;
            order.encode(out)?;
            tag(
                out,
                match reason {
                    CancelReject::UnknownOrder => 0,
                    CancelReject::NotOwner => 1,
                    CancelReject::SessionNotOpen => 2,
                    CancelReject::UnknownInstrument => 3,
                },
            )
        }
        CoreOutput::Fill(f) => {
            tag(out, 6)?;
            fill(f, out)
        }
        CoreOutput::Trade(t) => {
            tag(out, 7)?;
            trade(t, out)
        }
        CoreOutput::Done { order, terminal: t } => {
            tag(out, 8)?;
            order.encode(out)?;
            terminal(*t, out)
        }
        CoreOutput::Level(l) => {
            tag(out, 9)?;
            level(l, out)
        }
        CoreOutput::Fatal(f) => {
            tag(out, 10)?;
            fatal(f, out)
        }
        CoreOutput::AdlClose(a) => {
            tag(out, 11)?;
            a.exec.encode(out)?;
            a.account.encode(out)?;
            a.instrument.encode(out)?;
            a.lots.encode(out)?;
            a.position.encode(out)?;
            a.cash.encode(out)?;
            tag(out, a.at_mark.into())
        }
        // Issue #22: the command as on the input tape (tag 23 there), then
        // the counts or the reason.
        CoreOutput::MassCancelled(r) => {
            tag(out, 12)?;
            mass_cancel(&r.command, out)?;
            r.orders.encode(out)?;
            r.triggers.encode(out)
        }
        CoreOutput::MassCancelRejected { command, reason } => {
            tag(out, 13)?;
            mass_cancel(command, out)?;
            tag(
                out,
                match reason {
                    CancelReject::UnknownOrder => 0,
                    CancelReject::NotOwner => 1,
                    CancelReject::SessionNotOpen => 2,
                    CancelReject::UnknownInstrument => 3,
                },
            )
        }
    }
}

fn mass_cancel(m: &xynthex_core::orders::MassCancel, out: Out<'_>) -> R {
    use xynthex_core::orders::Side;
    encode_owner(m.owner, out)?;
    m.account.encode(out)?;
    m.instrument.encode(out)?;
    tag(
        out,
        match m.side {
            None => 0,
            Some(Side::Buy) => 1,
            Some(Side::Sell) => 2,
        },
    )?;
    m.triggers.encode(out)
}

fn index(e: &IndexEvent, out: Out<'_>) -> R {
    e.t.encode(out)?;
    e.value.encode(out)?;
    e.stale.encode(out)?;
    e.stale_count.encode(out)
}

fn fixing(f: &Fixing, out: Out<'_>) -> R {
    f.expiry.encode(out)?;
    f.k.encode(out)?;
    f.value.encode(out)
}

fn forward(f: &MarkForward, out: Out<'_>) -> R {
    f.value.encode(out)?;
    match f.rule {
        ForwardRule::SameExpiry => tag(out, 0),
        ForwardRule::Interpolated {
            fallback_samples,
            excluded,
            t_last,
        } => {
            tag(out, 1)?;
            fallback_samples.encode(out)?;
            excluded.encode(out)?;
            t_last.encode(out)
        }
        ForwardRule::Carry { excluded } => {
            tag(out, 2)?;
            excluded.encode(out)
        }
    }
}

fn mark(m: &MarkEvent, out: Out<'_>) -> R {
    m.instrument.encode(out)?;
    m.t.encode(out)?;
    m.value.encode(out)?;
    tag(
        out,
        match m.branch {
            MarkBranch::Index => 0,
            MarkBranch::Model => 1,
            MarkBranch::Basis => 2,
            MarkBranch::Settled => 3,
            MarkBranch::Seed => 4,
            MarkBranch::OptionSettled => 5,
            MarkBranch::OptionNoForward => 6,
            MarkBranch::OptionCertain => 7,
            MarkBranch::OptionBlack76 => 8,
        },
    )?;
    match &m.forward {
        None => tag(out, 0),
        Some(f) => {
            tag(out, 1)?;
            forward(f, out)
        }
    }
}

fn flow(f: &CcpFlow, out: Out<'_>) -> R {
    f.account.encode(out)?;
    f.instrument.encode(out)?;
    f.amount.canonical_bytes().encode(out)?;
    // A hedged account's long leg (ADR 0028), only when there is one: every
    // other flow keeps its bytes.
    match &f.long {
        None => Ok(()),
        Some(long) => long.canonical_bytes().encode(out),
    }
}

fn ledger_fill(f: &ledger::Fill, out: Out<'_>) -> R {
    f.seq.encode(out)?;
    f.t.encode(out)?;
    f.trade.encode(out)?;
    f.maker_exec.encode(out)?;
    f.taker_exec.encode(out)?;
    f.instrument.encode(out)?;
    f.maker.encode(out)?;
    f.taker.encode(out)?;
    tag(out, matches!(f.aggressor, ledger::Side::Sell).into())?;
    f.price.encode(out)?;
    f.quantity.encode(out)?;
    f.index.encode(out)?;
    f.mark.encode(out)?;
    // The legs (ADR 0028), only when an order named one.
    if f.maker_leg.is_some() || f.taker_leg.is_some() {
        tag(out, leg_tag(f.maker_leg))?;
        tag(out, leg_tag(f.taker_leg))?;
    }
    Ok(())
}

const fn leg_tag(leg: Option<ledger::PositionSide>) -> u8 {
    match leg {
        None => 0,
        Some(ledger::PositionSide::Long) => 1,
        Some(ledger::PositionSide::Short) => 2,
    }
}

fn ledger_input(i: &LedgerInput, out: Out<'_>) -> R {
    match i {
        LedgerInput::Endowment { seq, t, grants } => {
            tag(out, 0)?;
            seq.encode(out)?;
            t.encode(out)?;
            grants.encode(out)
        }
        LedgerInput::Fill(f) => {
            tag(out, 1)?;
            ledger_fill(f, out)
        }
        LedgerInput::CcpFlows {
            seq,
            t,
            cause,
            refs,
            flows,
        } => {
            tag(out, 2)?;
            seq.encode(out)?;
            t.encode(out)?;
            crate::run_files::encode_cause_refs(*cause, *refs, out)?;
            (flows.len() as u64).encode(out)?;
            flows.iter().try_for_each(|f| flow(f, out))
        }
        LedgerInput::Settle {
            seq,
            t,
            instrument,
            expiry,
            price,
        } => {
            tag(out, 3)?;
            seq.encode(out)?;
            t.encode(out)?;
            instrument.encode(out)?;
            expiry.encode(out)?;
            price.encode(out)
        }
        LedgerInput::InsuranceEndowment { seq, t, amount } => {
            tag(out, 4)?;
            seq.encode(out)?;
            t.encode(out)?;
            amount.encode(out)
        }
        LedgerInput::InsuranceDraw {
            seq,
            t,
            account,
            amount,
        } => {
            tag(out, 5)?;
            seq.encode(out)?;
            t.encode(out)?;
            account.encode(out)?;
            amount.encode(out)
        }
        LedgerInput::Adjust {
            seq,
            t,
            account,
            cash,
            base,
        } => {
            tag(out, 7)?;
            seq.encode(out)?;
            t.encode(out)?;
            account.encode(out)?;
            cash.encode(out)?;
            base.encode(out)
        }
        LedgerInput::Adl {
            seq,
            t,
            closes,
            top_up,
        } => {
            tag(out, 6)?;
            seq.encode(out)?;
            t.encode(out)?;
            (closes.len() as u64).encode(out)?;
            for c in closes {
                c.instrument.encode(out)?;
                (c.lines.len() as u64).encode(out)?;
                for l in &c.lines {
                    l.account.encode(out)?;
                    l.exec.encode(out)?;
                    l.lots.encode(out)?;
                    l.cash.encode(out)?;
                }
            }
            top_up.0.encode(out)?;
            top_up.1.encode(out)
        }
        LedgerInput::Carry { seq, t, position } => {
            tag(out, 8)?;
            seq.encode(out)?;
            t.encode(out)?;
            carried(position, out)
        }
        LedgerInput::CarryLegs { seq, t, legs } => {
            tag(out, 9)?;
            seq.encode(out)?;
            t.encode(out)?;
            carried_legs(legs, out)
        }
    }
}

/// The legs of a hedged account carried from the previous run (ADR 0028).
fn carried_legs(c: &ledger::CarriedLegs, out: Out<'_>) -> R {
    c.account.encode(out)?;
    c.instrument.encode(out)?;
    for (q, basis) in [c.long, c.short] {
        q.encode(out)?;
        basis.encode(out)?;
    }
    Ok(())
}

/// A position carried from the previous run (ADR 0026).
fn carried(c: &ledger::CarriedPosition, out: Out<'_>) -> R {
    c.account.encode(out)?;
    c.instrument.encode(out)?;
    c.q.encode(out)?;
    c.basis.encode(out)
}

fn funding(f: &FundingRecord, out: Out<'_>) -> R {
    f.instrument.encode(out)?;
    f.t.encode(out)?;
    f.premium.encode(out)?;
    f.valid_samples.encode(out)?;
    f.interest.encode(out)?;
    f.rate.encode(out)?;
    f.mark.encode(out)?;
    ledger_input(&f.input, out)
}

fn settlement(s: &SettlementRecord, out: Out<'_>) -> R {
    s.seq.encode(out)?;
    s.t.encode(out)?;
    s.instrument.encode(out)?;
    s.expiry.encode(out)?;
    s.price.encode(out)?;
    (s.rows.len() as u64).encode(out)?;
    s.rows.iter().try_for_each(|r| {
        r.account.encode(out)?;
        r.q.encode(out)?;
        r.basis.encode(out)?;
        r.transfer.encode(out)?;
        r.realised.encode(out)
    })
}

fn expiry(e: &ExpiryRecord, out: Out<'_>) -> R {
    e.expiry.encode(out)?;
    e.price.encode(out)?;
    e.samples.encode(out)?;
    e.fixings.encode(out)?;
    e.stale_count.encode(out)?;
    (e.settlements.len() as u64).encode(out)?;
    e.settlements.iter().try_for_each(|s| settlement(s, out))?;
    // `legs` (ADR 0028) is derived by the ledger and not encoded.
    // The samples earlier runs fixed (ADR 0025 addendum), only when there
    // are some: every other record keeps its bytes.
    match e.carried {
        Some((count, sum)) => {
            count.encode(out)?;
            sum.encode(out)
        }
        None => Ok(()),
    }
}

fn collateral(c: &CollateralView, out: Out<'_>) -> R {
    c.account.encode(out)?;
    c.cash_usdc.encode(out)?;
    c.xyz.encode(out)?;
    c.equity.encode(out)?;
    c.collateral.encode(out)?;
    c.im.encode(out)?;
    c.mm.encode(out)?;
    tag(
        out,
        match c.state {
            AccountState::Healthy => 0,
            AccountState::ReduceOnly => 1,
            AccountState::Default => 2,
        },
    )?;
    c.debt.encode(out)
}

/// One venue output in `xenc`.
pub struct Stable<'a>(pub &'a VenueOutput);

impl Encode for Stable<'_> {
    fn encode(&self, out: &mut Vec<u8>) -> R {
        match self.0 {
            VenueOutput::Fundamental(v) => {
                tag(out, 0)?;
                v.encode(out)
            }
            VenueOutput::Index(e) => {
                tag(out, 1)?;
                index(e, out)
            }
            VenueOutput::Fixing(f) => {
                tag(out, 2)?;
                fixing(f, out)
            }
            VenueOutput::Mark(m) => {
                tag(out, 3)?;
                mark(m, out)
            }
            VenueOutput::Funding(f) => {
                tag(out, 4)?;
                funding(f, out)
            }
            VenueOutput::Expiry(e) => {
                tag(out, 5)?;
                expiry(e, out)
            }
            VenueOutput::Collateral(c) => {
                tag(out, 6)?;
                collateral(c, out)
            }
            VenueOutput::Core(o) => {
                tag(out, 7)?;
                core(o, out)
            }
            VenueOutput::Fatal(text) => {
                tag(out, 8)?;
                text.encode(out)
            }
            VenueOutput::Listed(spec, collar, fees) => {
                tag(out, 9)?;
                listing(spec, *collar, out)?;
                encode_fees(fees, out)
            }
            VenueOutput::Roll(r) => {
                tag(out, 10)?;
                roll(r, out)
            }
            VenueOutput::Forward(f) => {
                tag(out, 11)?;
                f.t.encode(out)?;
                f.expiry.encode(out)?;
                forward(&f.forward, out)
            }
            VenueOutput::Vol(v) => {
                tag(out, 12)?;
                vol(v, out)
            }
            VenueOutput::Liquidation(r) => {
                tag(out, 13)?;
                liquidation(r, out)
            }
            VenueOutput::SpeedChanged(k) => {
                tag(out, 14)?;
                k.encode(out)
            }
            VenueOutput::SessionOpened { session, account } => {
                tag(out, 15)?;
                session.encode(out)?;
                account.encode(out)
            }
            VenueOutput::SessionOpenRejected { account, reason } => {
                tag(out, 16)?;
                account.encode(out)?;
                tag(
                    out,
                    match reason {
                        OpenReject::UnknownAccount => 0,
                        OpenReject::NotExternal => 1,
                        OpenReject::SessionLimit => 2,
                    },
                )
            }
            VenueOutput::SessionClosed {
                session,
                reason,
                cancelled,
            } => {
                tag(out, 17)?;
                session.encode(out)?;
                tag(out, close_reason_tag(*reason))?;
                cancelled.encode(out)
            }
            VenueOutput::SessionCloseRejected { session } => {
                tag(out, 18)?;
                session.encode(out)
            }
            VenueOutput::Trigger(e) => {
                tag(out, 19)?;
                trigger(e, out)
            }
            VenueOutput::AccountAdjusted(a) | VenueOutput::AccountAdjustRejected(a) => {
                tag(
                    out,
                    if matches!(self.0, VenueOutput::AccountAdjusted(_)) {
                        20
                    } else {
                        21
                    },
                )?;
                a.account.encode(out)?;
                a.cash.encode(out)?;
                a.base.encode(out)
            }
            VenueOutput::AccountOpened(a) | VenueOutput::AccountOpenRejected(a) => {
                tag(
                    out,
                    if matches!(self.0, VenueOutput::AccountOpened(_)) {
                        22
                    } else {
                        23
                    },
                )?;
                a.account.encode(out)?;
                a.max_sessions.encode(out)?;
                a.cash.encode(out)?;
                a.base.encode(out)
            }
            VenueOutput::Carried(c) => {
                tag(out, 24)?;
                carried(c, out)
            }
            VenueOutput::PositionModeChanged(c) => {
                tag(out, 26)?;
                c.account.encode(out)?;
                c.hedge.encode(out)
            }
            VenueOutput::PositionModeRejected { change, reason } => {
                tag(out, 27)?;
                change.account.encode(out)?;
                change.hedge.encode(out)?;
                tag(
                    out,
                    match reason {
                        PositionModeReject::UnknownAccount => 0,
                        PositionModeReject::OpenPosition => 1,
                        PositionModeReject::LiveOrder => 2,
                        PositionModeReject::OpenTrigger => 3,
                    },
                )
            }
            VenueOutput::CarriedLegs(c) => {
                tag(out, 28)?;
                carried_legs(c, out)
            }
            VenueOutput::CarrySettled(c) => {
                tag(out, 25)?;
                c.account.encode(out)?;
                c.symbol.encode(out)?;
                c.q.encode(out)?;
                c.price.encode(out)?;
                c.cash.encode(out)
            }
        }
    }
}

/// A liquidation record (sub-step 2.9, XM3-11a).
fn liquidation(r: &LiquidationRecord, out: Out<'_>) -> R {
    match r {
        LiquidationRecord::Due(accounts) => {
            tag(out, 0)?;
            (accounts.len() as u64).encode(out)?;
            for a in accounts {
                a.encode(out)?;
            }
            Ok(())
        }
        LiquidationRecord::Started(view) => {
            tag(out, 1)?;
            collateral(view, out)
        }
        LiquidationRecord::Plan {
            account,
            rule,
            orders,
        } => {
            tag(out, 2)?;
            account.encode(out)?;
            rule.encode(out)?;
            (orders.len() as u64).encode(out)?;
            for o in orders {
                o.instrument.encode(out)?;
                side(o.side, out)?;
                o.qty.encode(out)?;
                o.limit.encode(out)?;
            }
            Ok(())
        }
        LiquidationRecord::Adl(a) => {
            tag(out, 4)?;
            a.account.encode(out)?;
            a.y.encode(out)?;
            a.y_prime.encode(out)?;
            a.n.encode(out)?;
            a.n_all.encode(out)?;
            (a.lines.len() as u64).encode(out)?;
            for l in &a.lines {
                l.instrument.encode(out)?;
                l.counterparty.encode(out)?;
                l.rank.encode(out)?;
                l.lots.encode(out)?;
                tag(out, l.at_mark.into())?;
                l.exec_bankrupt.encode(out)?;
                l.exec_counterparty.encode(out)?;
            }
            Ok(())
        }
        LiquidationRecord::Earmark {
            account,
            amount,
            set,
        } => {
            tag(out, 5)?;
            account.encode(out)?;
            amount.encode(out)?;
            tag(out, (*set).into())
        }
        LiquidationRecord::Ended { account, outcome } => {
            tag(out, 3)?;
            account.encode(out)?;
            tag(
                out,
                match outcome {
                    Outcome::Recovered => 0,
                    Outcome::Open => 1,
                    Outcome::Uncovered => 2,
                    Outcome::PlanUnavailable => 3,
                    Outcome::ClosedCovered => 4,
                    Outcome::ClosedByAdl => 5,
                },
            )
        }
    }
}

fn listing(v: &ValidatedSpec, collar: Ticks, out: Out<'_>) -> R {
    let s = v.spec();
    s.id.encode(out)?;
    s.symbol.encode(out)?;
    match s.kind {
        InstrumentKind::Spot => tag(out, 0)?,
        InstrumentKind::Future => tag(out, 1)?,
        InstrumentKind::Perpetual => tag(out, 2)?,
        InstrumentKind::Option { strike, right } => {
            tag(out, 3)?;
            strike.encode(out)?;
            tag(out, matches!(right, OptionRight::Put).into())?;
        }
    }
    s.underlying.encode(out)?;
    s.quote.encode(out)?;
    s.settlement.encode(out)?;
    s.contract_size.encode(out)?;
    s.tick.encode(out)?;
    s.lot.encode(out)?;
    s.min_qty.encode(out)?;
    s.max_qty.encode(out)?;
    s.fee_schedule.encode(out)?;
    match &s.dated {
        None => tag(out, 0)?,
        // Tag 1 keeps the X-M2 bytes when the key is the expiry; tag 2
        // carries an explicit key (a compressed calendar, ECON 3.7).
        Some(d) => {
            let key = d.date_key.filter(|k| *k != d.expiry);
            tag(out, if key.is_some() { 2 } else { 1 })?;
            d.expiry.encode(out)?;
            d.listing_time.encode(out)?;
            d.settlement_window.encode(out)?;
            if let Some(k) = key {
                k.encode(out)?;
            }
        }
    }
    v.k_cash().encode(out)?;
    collar.encode(out)
}

/// The listings in `xenc`, which [`crate::run_files`] stores and compares.
///
/// # Errors
///
/// An [`XencError`] if a value does not encode.
pub fn listing_bytes(list: &[(ValidatedSpec, Ticks)]) -> Result<Vec<u8>, XencError> {
    let mut out = Vec::new();
    (list.len() as u64).encode(&mut out)?;
    for (spec, collar) in list {
        listing(spec, *collar, &mut out)?;
    }
    Ok(out)
}

fn rule(r: Rule, out: Out<'_>) -> R {
    tag(
        out,
        match r {
            Rule::Daily => 0,
            Rule::Weekly => 1,
            Rule::Monthly => 2,
            Rule::Quarterly => 3,
        },
    )
}

fn listed_side(l: &RollListed, out: Out<'_>) -> R {
    (l.cascade.len() as u64).encode(out)?;
    for r in &l.cascade {
        rule(*r, out)?;
    }
    l.day.encode(out)?;
    rule(l.rule, out)
}

/// A roll record (ECON 3.8): the settled day and its class, the option
/// side, then the futures side if a future settled.
fn roll(r: &RollRecord, out: Out<'_>) -> R {
    r.settled.encode(out)?;
    rule(r.class, out)?;
    listed_side(&r.option, out)?;
    match &r.future {
        None => tag(out, 0),
        Some(f) => {
            tag(out, 1)?;
            listed_side(f, out)
        }
    }
}

/// A `book` volatility record (ECON 6.6.5).
fn vol(v: &VolEvent, out: Out<'_>) -> R {
    v.t.encode(out)?;
    v.expiry.encode(out)?;
    match v.branch {
        VolBranch::Book => tag(out, 0)?,
        VolBranch::Fallback(f) => {
            let (code, at) = match f {
                Fallback::Quorum => (1, 0),
                Fallback::Slope(i) => (2, i),
                Fallback::Butterfly(i) => (3, i),
                Fallback::Calendar(i) => (4, i),
                Fallback::Arithmetic => (5, 0),
            };
            tag(out, code)?;
            at.encode(out)?;
        }
    }
    (v.observations, v.usable).encode(out)?;
    for f in v.failures {
        f.encode(out)?;
    }
    tag(out, u8::from(v.calendar_skipped))
}

fn trigger(e: &TriggerEvent, out: Out<'_>) -> R {
    use xynthex_core::triggers::{TriggerCancelReason as C, TriggerReject as J};
    match e {
        TriggerEvent::Accepted { id, trigger } => {
            tag(out, 0)?;
            id.0.encode(out)?;
            xynthex_core::triggers::encode_place(trigger, out)
        }
        TriggerEvent::Fired {
            id,
            account,
            child,
            qty,
        } => {
            tag(out, 1)?;
            id.0.encode(out)?;
            account.encode(out)?;
            child.encode(out)?;
            qty.encode(out)
        }
        TriggerEvent::Cancelled {
            id,
            account,
            reason,
        } => {
            tag(out, 2)?;
            id.0.encode(out)?;
            account.encode(out)?;
            tag(
                out,
                match reason {
                    C::Requested => 0,
                    C::Liquidation => 1,
                    C::ReduceOnly => 2,
                    C::Oco => 3,
                    C::Expired => 4,
                    C::SessionClosed => 5,
                },
            )
        }
        TriggerEvent::Rejected {
            account,
            cl_ord_id,
            reason,
        } => {
            tag(out, 3)?;
            account.encode(out)?;
            cl_ord_id.encode(out)?;
            tag(
                out,
                match reason {
                    J::UnknownAccount => 0,
                    J::UnknownInstrument => 1,
                    J::Invalid => 2,
                    J::DuplicateClOrdId => 3,
                    J::UnknownTrigger => 4,
                    J::Session => 5,
                    J::NotOwner => 6,
                    J::QuantityOutOfRange => 7,
                    J::PositionSide => 8,
                },
            )
        }
        TriggerEvent::Deferred { id } => {
            tag(out, 4)?;
            id.0.encode(out)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xynthex_types::xenc::to_bytes;
    use xynthex_types::{Decimal, InstrumentId, Lots};

    // Pins the format: a change here changes every tape hash.
    #[test]
    fn a_level_delta_has_fixed_bytes() {
        let output = VenueOutput::Core(CoreOutput::Level(LevelDelta {
            instrument: InstrumentId(1),
            side: Side::Sell,
            price: Ticks(2),
            qty: Lots(3),
        }));
        let mut expected = vec![7, 9, 1, 0, 0, 0, 1];
        expected.extend_from_slice(&2u128.to_le_bytes());
        expected.extend_from_slice(&3u64.to_le_bytes());
        assert_eq!(to_bytes(&Stable(&output)).unwrap(), expected);
    }

    /// XM8-14: the fee a fill carries is not encoded, so adding it moved
    /// no output hash and no golden (the goldens tests pin the rest).
    #[test]
    fn a_fills_fee_is_not_encoded() {
        use xynthex_core::outputs::{Fill, Liquidity};
        use xynthex_types::{AccountId, ExecId, OrderId, Seq, TradeId};
        let fill = |fee| {
            VenueOutput::Core(CoreOutput::Fill(Fill {
                exec: ExecId {
                    seq: Seq(4),
                    index: 1,
                },
                trade: TradeId(9),
                order: OrderId(3),
                account: AccountId(2),
                instrument: InstrumentId(1),
                side: Side::Buy,
                liquidity: Liquidity::Taker,
                price: Ticks(10_085),
                qty: Lots(1),
                leaves: Lots(0),
                fee,
                leg: None,
            }))
        };
        let plain = to_bytes(&Stable(&fill(0))).unwrap();
        assert_eq!(to_bytes(&Stable(&fill(5_042))).unwrap(), plain);
        assert_eq!(to_bytes(&Stable(&fill(-100))).unwrap(), plain);
    }

    #[test]
    fn a_different_value_encodes_differently() {
        let a = to_bytes(&Stable(&VenueOutput::Fundamental(Decimal::ONE))).unwrap();
        let b = to_bytes(&Stable(&VenueOutput::Fundamental(Decimal::TWO))).unwrap();
        assert_ne!(a, b);
    }
}
