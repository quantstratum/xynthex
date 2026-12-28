//! [`Ck`] for the shared types the core state holds: specs, orders,
//! ledger records, the grid and the reference records.

use super::codec::{Ck, R, ck_struct, ck_unit_enum, invalid, tag, unknown};
use crate::book_vol::{Fallback, StrikeVol, VolBranch, VolEvent};
use crate::calendar::{Grid, Owned, Rule};
use crate::ledger::collateral::AccountState;
use crate::ledger::fees::{FeeBasis, FeeSchedule};
use crate::ledger::{Legs, Position, SettlementRecord, SettlementRow};
use crate::listing::Chain;
use crate::orders::{OrderEntry, OrderFlags, Owner, Side, Tif};
use crate::reference::{ForwardRule, MarkForward};
use crate::router::InstrumentStatus;
use crate::venue::GridState;
use orderbook_rs::STPMode;
use xynthex_types::xenc::{Decode, Decoder, Encode};
use xynthex_types::{
    CashQuantum, DatedTerms, Decimal, InstrumentKind, InstrumentSpec, OptionRight, ValidatedSpec,
};

ck_unit_enum!(OptionRight { Call, Put });
ck_unit_enum!(Side { Buy, Sell });
ck_unit_enum!(Tif { Gtc, Ioc, Fok });
ck_unit_enum!(AccountState {
    Healthy,
    ReduceOnly,
    Default
});
ck_unit_enum!(Rule {
    Daily,
    Weekly,
    Monthly,
    Quarterly
});
ck_unit_enum!(InstrumentStatus {
    Active,
    Halted,
    Settling,
    Expired
});
ck_unit_enum!(STPMode {
    None,
    CancelTaker,
    CancelMaker,
    CancelBoth
});

impl Ck for InstrumentKind {
    fn put(&self, out: &mut Vec<u8>) -> R<()> {
        match self {
            Self::Spot => tag(out, 0),
            Self::Future => tag(out, 1),
            Self::Perpetual => tag(out, 2),
            Self::Option { strike, right } => {
                tag(out, 3);
                strike.put(out)?;
                right.put(out)?;
            }
        }
        Ok(())
    }
    fn get(d: &mut Decoder<'_>) -> R<Self> {
        Ok(match d.tag()? {
            0 => Self::Spot,
            1 => Self::Future,
            2 => Self::Perpetual,
            3 => Self::Option {
                strike: u64::get(d)?,
                right: OptionRight::get(d)?,
            },
            t => return Err(unknown("InstrumentKind", t)),
        })
    }
}

ck_struct!(DatedTerms {
    expiry,
    listing_time,
    settlement_window,
    date_key
});
ck_struct!(InstrumentSpec {
    id,
    symbol,
    kind,
    underlying,
    quote,
    settlement,
    contract_size,
    tick,
    lot,
    min_qty,
    max_qty,
    fee_schedule,
    dated
});

impl Ck for CashQuantum {
    fn put(&self, out: &mut Vec<u8>) -> R<()> {
        self.dp().encode(out)
    }
    fn get(d: &mut Decoder<'_>) -> R<Self> {
        let dp = u32::decode(d)?;
        let value =
            Decimal::try_from_i128_with_scale(1, dp).map_err(|_| invalid("cash quantum"))?;
        Self::new(value).map_err(|_| invalid("cash quantum"))
    }
}

/// A validated spec is its spec and its cash quantum; decoding validates
/// it again, so `k_cash` is recomputed, never trusted.
impl Ck for ValidatedSpec {
    fn put(&self, out: &mut Vec<u8>) -> R<()> {
        self.spec().put(out)?;
        self.cash_quantum().put(out)
    }
    fn get(d: &mut Decoder<'_>) -> R<Self> {
        let spec = InstrumentSpec::get(d)?;
        let c_q = CashQuantum::get(d)?;
        spec.validate(c_q).map_err(|_| invalid("instrument spec"))
    }
}

impl Ck for Owner {
    fn put(&self, out: &mut Vec<u8>) -> R<()> {
        match self {
            Self::Agent(a) => {
                tag(out, 0);
                a.put(out)
            }
            Self::Session(s) => {
                tag(out, 1);
                s.put(out)
            }
            Self::Liquidation => {
                tag(out, 2);
                Ok(())
            }
        }
    }
    fn get(d: &mut Decoder<'_>) -> R<Self> {
        Ok(match d.tag()? {
            0 => Self::Agent(Ck::get(d)?),
            1 => Self::Session(Ck::get(d)?),
            2 => Self::Liquidation,
            t => return Err(unknown("Owner", t)),
        })
    }
}

/// An order entry without its flags, as schema 1 wrote it: the flags of
/// the orders that have any follow the order table in schema 2
/// (`venue_checkpoint`), so a state with no flagged order keeps its
/// schema 1 bytes.
impl Ck for OrderEntry {
    fn put(&self, out: &mut Vec<u8>) -> R<()> {
        self.id.put(out)?;
        self.instrument.put(out)?;
        self.owner.put(out)?;
        self.account.put(out)?;
        self.cl_ord_id.put(out)?;
        self.side.put(out)?;
        self.limit.put(out)?;
        self.qty.put(out)?;
        self.leaves.put(out)?;
        self.tif.put(out)?;
        self.t_submit.put(out)
    }
    fn get(d: &mut Decoder<'_>) -> R<Self> {
        Ok(Self {
            id: Ck::get(d)?,
            instrument: Ck::get(d)?,
            owner: Ck::get(d)?,
            account: Ck::get(d)?,
            cl_ord_id: Ck::get(d)?,
            side: Ck::get(d)?,
            limit: Ck::get(d)?,
            qty: Ck::get(d)?,
            leaves: Ck::get(d)?,
            tif: Ck::get(d)?,
            t_submit: Ck::get(d)?,
            flags: OrderFlags::NONE,
        })
    }
}

/// The flags of one order: their bits, an unknown bit or none refused
/// (an order with no flag is not listed).
impl Ck for OrderFlags {
    fn put(&self, out: &mut Vec<u8>) -> R<()> {
        self.bits().put(out)?;
        match self.display {
            None => Ok(()),
            Some(display) => display.put(out),
        }
    }
    fn get(d: &mut Decoder<'_>) -> R<Self> {
        let bits = u8::get(d)?;
        let mut flags =
            Self::from_bits(bits & !Self::DISPLAY_BIT).ok_or_else(|| invalid("order flags"))?;
        if bits & Self::DISPLAY_BIT != 0 {
            flags.display = Some(<xynthex_types::Lots as Ck>::get(d)?).filter(|l| l.0 > 0);
        }
        // A display of 0 leaves the flag it announced unset: refused too.
        if flags.is_none() || flags.bits() != bits {
            return Err(invalid("order flags"));
        }
        Ok(flags)
    }
}
ck_struct!(Position {
    q,
    basis,
    realised,
    fees,
    funding
});
ck_struct!(Legs { long, short });
ck_struct!(SettlementRow {
    account,
    q,
    basis,
    transfer,
    realised
});
ck_struct!(SettlementRecord {
    seq,
    t,
    instrument,
    expiry,
    price,
    rows
});

impl Ck for FeeBasis {
    fn put(&self, out: &mut Vec<u8>) -> R<()> {
        match self {
            Self::Notional => tag(out, 0),
            Self::UnderlyingCapped { cap } => {
                tag(out, 1);
                cap.put(out)?;
            }
            Self::Premium => tag(out, 2),
        }
        Ok(())
    }
    fn get(d: &mut Decoder<'_>) -> R<Self> {
        Ok(match d.tag()? {
            0 => Self::Notional,
            1 => Self::UnderlyingCapped {
                cap: Decimal::get(d)?,
            },
            2 => Self::Premium,
            t => return Err(unknown("FeeBasis", t)),
        })
    }
}
ck_struct!(FeeSchedule {
    maker_bps,
    taker_bps,
    basis
});

ck_struct!(Owned { day, rule });
ck_struct!(Grid { options, futures });
ck_struct!(Chain {
    expiry,
    day,
    d,
    lo,
    hi,
    listed,
    refresh_series
});
ck_struct!(GridState {
    grid,
    chains,
    refresh_series,
    t0
});

impl Ck for ForwardRule {
    fn put(&self, out: &mut Vec<u8>) -> R<()> {
        match self {
            Self::SameExpiry => tag(out, 0),
            Self::Interpolated {
                fallback_samples,
                excluded,
                t_last,
            } => {
                tag(out, 1);
                fallback_samples.put(out)?;
                excluded.put(out)?;
                t_last.put(out)?;
            }
            Self::Carry { excluded } => {
                tag(out, 2);
                excluded.put(out)?;
            }
        }
        Ok(())
    }
    fn get(d: &mut Decoder<'_>) -> R<Self> {
        Ok(match d.tag()? {
            0 => Self::SameExpiry,
            1 => Self::Interpolated {
                fallback_samples: Ck::get(d)?,
                excluded: Ck::get(d)?,
                t_last: Ck::get(d)?,
            },
            2 => Self::Carry {
                excluded: Ck::get(d)?,
            },
            t => return Err(unknown("ForwardRule", t)),
        })
    }
}
ck_struct!(MarkForward { value, rule });

impl Ck for Fallback {
    fn put(&self, out: &mut Vec<u8>) -> R<()> {
        match self {
            Self::Quorum => tag(out, 0),
            Self::Slope(i) => {
                tag(out, 1);
                i.put(out)?;
            }
            Self::Butterfly(i) => {
                tag(out, 2);
                i.put(out)?;
            }
            Self::Calendar(i) => {
                tag(out, 3);
                i.put(out)?;
            }
            Self::Arithmetic => tag(out, 4),
        }
        Ok(())
    }
    fn get(d: &mut Decoder<'_>) -> R<Self> {
        Ok(match d.tag()? {
            0 => Self::Quorum,
            1 => Self::Slope(Ck::get(d)?),
            2 => Self::Butterfly(Ck::get(d)?),
            3 => Self::Calendar(Ck::get(d)?),
            4 => Self::Arithmetic,
            t => return Err(unknown("Fallback", t)),
        })
    }
}

impl Ck for VolBranch {
    fn put(&self, out: &mut Vec<u8>) -> R<()> {
        match self {
            Self::Book => {
                tag(out, 0);
                Ok(())
            }
            Self::Fallback(f) => {
                tag(out, 1);
                f.put(out)
            }
        }
    }
    fn get(d: &mut Decoder<'_>) -> R<Self> {
        Ok(match d.tag()? {
            0 => Self::Book,
            1 => Self::Fallback(Ck::get(d)?),
            t => return Err(unknown("VolBranch", t)),
        })
    }
}
ck_struct!(VolEvent {
    t,
    expiry,
    branch,
    observations,
    usable,
    failures,
    calendar_skipped
});
ck_struct!(StrikeVol { s, t_last });
