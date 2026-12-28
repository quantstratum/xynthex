//! Market data frames (`docs/design/gateway.md` 13.4, 13.5), encoded with
//! the generated codecs. Every value is a simulated time or a core
//! integer, set at encode; no wall time (except `RunStatus`, not here).

use ironsbe_core::error::EncodeError;
use xynthex_core::orders::Side;
use xynthex_gateway::feeds::{InstrumentView, MdMessage, ViewState};
use xynthex_gateway::queues::{Queue, QueuedOrder};
use xynthex_types::{Decimal, InstrumentId, Ticks};

use crate::codec;
use crate::values;

/// The transport's frame limit (`ironsbe-transport` 64 KiB default).
pub const MAX_FRAME: usize = 64 * 1024;

/// The most levels a part holds whatever `snapshot_part_levels` says, so
/// a part always fits one frame (header, block, group header, 25 bytes a
/// level).
pub const MAX_LEVELS: usize = (MAX_FRAME - 64) / 25;
/// The most orders (33 bytes each) one `BookOrders` part holds.
pub const MAX_ORDERS: usize = (MAX_FRAME - 64) / 33;

/// A reusable scratch buffer for one connection's frames.
pub struct Frames {
    buf: Vec<u8>,
}

impl std::fmt::Debug for Frames {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Frames")
    }
}

impl Default for Frames {
    fn default() -> Self {
        Self {
            buf: vec![0; MAX_FRAME],
        }
    }
}

/// The release a frame belongs to: `(feedSeq, releaseT)`.
pub type Release = (u64, u64);

fn dec(e: &mut codec::Dec128Encoder<'_>, d: Decimal) {
    let m = d.mantissa();
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    e.set_lo(m as u64)
        .set_hi((m >> 64) as i64)
        .set_scale(u8::try_from(d.scale()).unwrap_or(28));
}

fn ticks(e: &mut codec::Ticks128Encoder<'_>, t: Ticks) {
    #[allow(clippy::cast_possible_truncation)]
    e.set_lo(t.0 as u64).set_hi((t.0 >> 64) as u64);
}

/// A `Decimal` from its composite.
#[must_use]
pub fn decimal(d: &codec::Dec128<'_>) -> Option<Decimal> {
    let m = (i128::from(d.hi()) << 64) | i128::from(d.lo());
    Decimal::try_from_i128_with_scale(m, u32::from(d.scale())).ok()
}

/// Ticks from their composite.
#[must_use]
pub fn ticks_of(t: &codec::Ticks128<'_>) -> u128 {
    (u128::from(t.hi()) << 64) | u128::from(t.lo())
}

fn text<const N: usize>(s: &str) -> [u8; N] {
    let mut out = [0u8; N];
    let b = s.as_bytes();
    let n = b.len().min(N);
    out[..n].copy_from_slice(&b[..n]);
    out
}

impl Frames {
    fn frame(
        &mut self,
        f: impl FnOnce(&mut [u8]) -> Result<usize, EncodeError>,
    ) -> Result<Vec<u8>, EncodeError> {
        let n = f(&mut self.buf)?;
        Ok(self.buf[..n].to_vec())
    }

    /// `MdLogonAck` (2).
    ///
    /// # Errors
    ///
    /// [`EncodeError`] if the frame does not fit.
    pub fn logon_ack(
        &mut self,
        feed: u32,
        heartbeat_ms: u32,
        part_levels: u32,
        cash_decimals: u32,
        xyz_quantum: Decimal,
    ) -> Result<Vec<u8>, EncodeError> {
        self.frame(|b| {
            let mut e = codec::MdLogonAckEncoder::wrap(b, 0)?;
            e.set_feed(feed)
                .set_protocol_version(1)
                .set_heartbeat_ms(heartbeat_ms)
                .set_snapshot_part_levels(part_levels)
                .set_cash_decimals(cash_decimals);
            dec(&mut e.set_xyz_quantum(), xyz_quantum);
            Ok(e.finish())
        })
    }

    /// `MdLogonReject` (3).
    ///
    /// # Errors
    ///
    /// As [`Self::logon_ack`].
    pub fn logon_reject(&mut self, reason: u16) -> Result<Vec<u8>, EncodeError> {
        self.frame(|b| {
            let mut e = codec::MdLogonRejectEncoder::wrap(b, 0)?;
            e.set_reason(reason);
            Ok(e.finish())
        })
    }

    /// `SubscribeAck` (6).
    ///
    /// # Errors
    ///
    /// As [`Self::logon_ack`].
    pub fn subscribe_ack(&mut self, request: u32) -> Result<Vec<u8>, EncodeError> {
        self.frame(|b| {
            let mut e = codec::SubscribeAckEncoder::wrap(b, 0)?;
            e.set_request_id(request);
            Ok(e.finish())
        })
    }

    /// `SubscribeReject` (7).
    ///
    /// # Errors
    ///
    /// As [`Self::logon_ack`].
    pub fn subscribe_reject(
        &mut self,
        request: u32,
        reason: u16,
        instrument: u32,
    ) -> Result<Vec<u8>, EncodeError> {
        self.frame(|b| {
            let mut e = codec::SubscribeRejectEncoder::wrap(b, 0)?;
            e.set_request_id(request)
                .set_reason(reason)
                .set_instrument(instrument);
            Ok(e.finish())
        })
    }

    /// `DefinitionsEnd` (24).
    ///
    /// # Errors
    ///
    /// As [`Self::logon_ack`].
    pub fn definitions_end(&mut self, request: u32, def_seq: u64) -> Result<Vec<u8>, EncodeError> {
        self.frame(|b| {
            let mut e = codec::DefinitionsEndEncoder::wrap(b, 0)?;
            e.set_request_id(request).set_def_seq(def_seq);
            Ok(e.finish())
        })
    }

    /// `Heartbeat` (21) with the last release.
    ///
    /// # Errors
    ///
    /// As [`Self::logon_ack`].
    pub fn heartbeat(&mut self, r: Release) -> Result<Vec<u8>, EncodeError> {
        self.frame(|b| {
            let mut e = codec::HeartbeatEncoder::wrap(b, 0)?;
            e.set_feed_seq(r.0).set_release_t(r.1);
            Ok(e.finish())
        })
    }

    /// `RunEnded` (23).
    ///
    /// # Errors
    ///
    /// As [`Self::logon_ack`].
    pub fn run_ended(&mut self, feed_seq: u64) -> Result<Vec<u8>, EncodeError> {
        self.frame(|b| {
            let mut e = codec::RunEndedEncoder::wrap(b, 0)?;
            e.set_feed_seq(feed_seq);
            Ok(e.finish())
        })
    }

    /// `InstrumentDefinition` (8) of a view's instrument, with `def_seq`.
    ///
    /// # Errors
    ///
    /// As [`Self::logon_ack`].
    pub fn definition(
        &mut self,
        i: &InstrumentView,
        def_seq: u64,
        event_t: u64,
        r: Release,
    ) -> Result<Vec<u8>, EncodeError> {
        self.spec(&i.spec, values::status(i.status), def_seq, event_t, r)
    }

    fn spec(
        &mut self,
        v: &xynthex_types::ValidatedSpec,
        status: u8,
        def_seq: u64,
        event_t: u64,
        r: Release,
    ) -> Result<Vec<u8>, EncodeError> {
        let s = v.spec();
        let (kind, put_call, strike) = values::kind(s.kind);
        self.frame(|b| {
            let mut e = codec::InstrumentDefinitionEncoder::wrap(b, 0)?;
            e.set_feed_seq(r.0)
                .set_release_t(r.1)
                .set_def_seq(def_seq)
                .set_event_t(event_t)
                .set_instrument(s.id.0)
                .set_symbol(&text::<32>(&s.symbol))
                .set_kind(kind)
                .set_underlying(&text::<8>(&s.underlying.to_string()))
                .set_quote(&text::<8>(&s.quote.to_string()))
                .set_settlement(&text::<8>(&s.settlement.to_string()))
                .set_min_qty(s.min_qty.0)
                .set_max_qty(s.max_qty.0)
                .set_fee_schedule(s.fee_schedule.0)
                .set_expiry(s.dated.map_or(0, |d| d.expiry.0))
                .set_listing_time(s.dated.map_or(0, |d| d.listing_time.0))
                .set_put_call(put_call)
                .set_status(status);
            dec(&mut e.set_contract_size(), s.contract_size);
            dec(&mut e.set_tick(), s.tick);
            dec(&mut e.set_lot(), s.lot);
            dec(&mut e.set_strike(), Decimal::from(strike));
            Ok(e.finish())
        })
    }

    /// The `BookSnapshot` (10) parts of one instrument of a view.
    ///
    /// # Errors
    ///
    /// As [`Self::logon_ack`].
    pub fn book(
        &mut self,
        id: InstrumentId,
        i: &InstrumentView,
        part_levels: usize,
        r: Release,
    ) -> Result<Vec<Vec<u8>>, EncodeError> {
        // Best first per side: bids descending, then asks ascending.
        let bids = i
            .levels
            .iter()
            .filter(|((s, _), _)| matches!(s, xynthex_core::orders::Side::Buy))
            .rev();
        let asks = i
            .levels
            .iter()
            .filter(|((s, _), _)| matches!(s, xynthex_core::orders::Side::Sell));
        let levels: Vec<_> = bids.chain(asks).collect();
        let size = part_levels.clamp(1, MAX_LEVELS);
        let chunks: Vec<_> = if levels.is_empty() {
            vec![&levels[..]]
        } else {
            levels.chunks(size).collect()
        };
        let last = chunks.len() - 1;
        let mut out = Vec::with_capacity(chunks.len());
        for (part, chunk) in chunks.into_iter().enumerate() {
            out.push(self.frame(|b| {
                let mut e = codec::BookSnapshotEncoder::wrap(b, 0)?;
                e.set_feed_seq(r.0)
                    .set_release_t(r.1)
                    .set_instrument(id.0)
                    .set_inst_seq(i.inst_seq)
                    .set_part(u32::try_from(part).unwrap_or(u32::MAX))
                    .set_last_part(u8::from(part == last));
                {
                    let n = u16::try_from(chunk.len()).unwrap_or(u16::MAX);
                    let mut g = e.levels_count(n)?;
                    for ((side, price), qty) in chunk {
                        let Some(mut l) = g.next_entry()? else { break };
                        l.set_side(values::side(*side)).set_qty(qty.0);
                        ticks(&mut l.set_price(), *price);
                    }
                }
                e.finish()
            })?);
        }
        Ok(out)
    }

    /// The `BookOrders` (25) parts of a book's levels, or of a delta's
    /// (ADR 0032): one row per order, a level's rows together and in queue
    /// order. A level that emptied has none. Always at least one part, so a
    /// reader knows the queues of every `instSeq` that changed them.
    ///
    /// # Errors
    ///
    /// As [`Self::logon_ack`].
    pub fn book_orders<'a>(
        &mut self,
        id: InstrumentId,
        inst_seq: u64,
        levels: impl IntoIterator<Item = (Side, Ticks, &'a Queue)>,
        part_rows: usize,
        r: Release,
    ) -> Result<Vec<Vec<u8>>, EncodeError> {
        let rows: Vec<(Side, Ticks, QueuedOrder)> = levels
            .into_iter()
            .flat_map(|(s, p, q)| q.iter().map(move |o| (s, p, *o)))
            .collect();
        let size = part_rows.clamp(1, MAX_ORDERS);
        let chunks: Vec<_> = if rows.is_empty() {
            vec![&rows[..]]
        } else {
            rows.chunks(size).collect()
        };
        let last = chunks.len() - 1;
        let mut out = Vec::with_capacity(chunks.len());
        for (part, chunk) in chunks.into_iter().enumerate() {
            out.push(self.frame(|b| {
                let mut e = codec::BookOrdersEncoder::wrap(b, 0)?;
                e.set_feed_seq(r.0)
                    .set_release_t(r.1)
                    .set_instrument(id.0)
                    .set_inst_seq(inst_seq)
                    .set_part(u32::try_from(part).unwrap_or(u32::MAX))
                    .set_last_part(u8::from(part == last));
                {
                    let n = u16::try_from(chunk.len()).unwrap_or(u16::MAX);
                    let mut g = e.orders_count(n)?;
                    for (side, price, o) in chunk {
                        let Some(mut l) = g.next_entry()? else { break };
                        l.set_side(values::side(*side))
                            .set_order_id(o.order.0)
                            .set_qty(o.qty.0);
                        ticks(&mut l.set_price(), *price);
                    }
                }
                e.finish()
            })?);
        }
        Ok(out)
    }

    /// `RefSnapshot` (19) of a view.
    ///
    /// # Errors
    ///
    /// As [`Self::logon_ack`].
    pub fn reference(&mut self, v: &ViewState, r: Release) -> Result<Vec<u8>, EncodeError> {
        self.frame(|b| {
            let mut e = codec::RefSnapshotEncoder::wrap(b, 0)?;
            e.set_feed_seq(r.0)
                .set_release_t(r.1)
                .set_ref_seq(v.ref_seq);
            match &v.index {
                Some(ix) => {
                    e.set_index_event_t(ix.t.0)
                        .set_index_stale(u8::from(ix.stale))
                        .set_has_index(1);
                    dec(&mut e.set_index_value(), ix.value);
                }
                None => {
                    e.set_index_event_t(0).set_index_stale(0).set_has_index(0);
                    dec(&mut e.set_index_value(), Decimal::ZERO);
                }
            }
            {
                let n = u16::try_from(v.forwards.len()).unwrap_or(u16::MAX);
                let mut g = e.forwards_count(n)?;
                for f in v.forwards.values() {
                    let Some(mut x) = g.next_entry()? else { break };
                    x.set_expiry(f.expiry.0).set_event_t(f.t.0);
                    dec(&mut x.set_value(), f.forward.value);
                }
            }
            {
                let all: Vec<_> = v.fixings.values().flatten().collect();
                let n = u16::try_from(all.len()).unwrap_or(u16::MAX);
                let mut g = e.fixings_count(n)?;
                for f in all {
                    let Some(mut x) = g.next_entry()? else { break };
                    x.set_expiry(f.expiry.0).set_k(f.k);
                    dec(&mut x.set_value(), f.value);
                }
            }
            e.finish()
        })
    }

    /// The frames of one released message in release `r`: one, or the
    /// parts of a large `BookDelta` (at most `part_levels` levels each);
    /// none for `Sealed` (the connection sends `RunEnded`).
    ///
    /// # Errors
    ///
    /// As [`Self::logon_ack`].
    #[allow(clippy::too_many_lines)] // one arm per message, as in 13.4
    pub fn released(
        &mut self,
        m: &MdMessage,
        r: Release,
        part_levels: usize,
    ) -> Result<Vec<Vec<u8>>, EncodeError> {
        let f = match m {
            MdMessage::Definition {
                def_seq,
                event_t,
                spec,
            } => self.spec(
                spec,
                values::status(xynthex_core::router::InstrumentStatus::Active),
                *def_seq,
                event_t.0,
                r,
            )?,
            MdMessage::Status {
                def_seq,
                event_t,
                instrument,
                status,
            } => self.frame(|b| {
                let mut e = codec::InstrumentStatusEncoder::wrap(b, 0)?;
                e.set_feed_seq(r.0)
                    .set_release_t(r.1)
                    .set_def_seq(*def_seq)
                    .set_event_t(event_t.0)
                    .set_instrument(instrument.0)
                    .set_status(values::status(*status));
                Ok(e.finish())
            })?,
            MdMessage::BookDelta {
                inst_seq,
                instrument,
                levels,
                queues: _,
            } => {
                // Split like a snapshot (13.4): every part within the frame
                // limit, all with the delta's `instSeq` and release, in
                // order; the client applies them in order.
                let size = part_levels.clamp(1, MAX_LEVELS);
                let chunks: Vec<_> = if levels.is_empty() {
                    vec![&levels[..]]
                } else {
                    levels.chunks(size).collect()
                };
                let last = chunks.len() - 1;
                let mut parts = Vec::with_capacity(chunks.len());
                for (part, chunk) in chunks.into_iter().enumerate() {
                    parts.push(self.frame(|b| {
                        let mut e = codec::BookDeltaEncoder::wrap(b, 0)?;
                        e.set_feed_seq(r.0)
                            .set_release_t(r.1)
                            .set_instrument(instrument.0)
                            .set_inst_seq(*inst_seq)
                            .set_part(u32::try_from(part).unwrap_or(u32::MAX))
                            .set_last_part(u8::from(part == last));
                        {
                            let n = u16::try_from(chunk.len()).unwrap_or(u16::MAX);
                            let mut g = e.levels_count(n)?;
                            for (side, price, qty) in chunk {
                                let Some(mut l) = g.next_entry()? else { break };
                                l.set_side(values::side(*side)).set_qty(qty.0);
                                ticks(&mut l.set_price(), *price);
                            }
                        }
                        e.finish()
                    })?);
                }
                return Ok(parts);
            }
            MdMessage::Trade {
                inst_seq,
                event_t,
                trade,
            } => self.frame(|b| {
                let mut e = codec::TradeEncoder::wrap(b, 0)?;
                e.set_feed_seq(r.0)
                    .set_release_t(r.1)
                    .set_instrument(trade.instrument.0)
                    .set_inst_seq(*inst_seq)
                    .set_event_t(event_t.0)
                    .set_trade_id(trade.id.0)
                    .set_qty(trade.qty.0)
                    .set_taker_side(values::side(trade.taker_side));
                ticks(&mut e.set_price(), trade.price);
                Ok(e.finish())
            })?,
            MdMessage::Mark {
                inst_seq,
                event_t,
                mark,
                open_interest,
            } => self.frame(|b| {
                let mut e = codec::MarkEncoder::wrap(b, 0)?;
                e.set_feed_seq(r.0)
                    .set_release_t(r.1)
                    .set_instrument(mark.instrument.0)
                    .set_inst_seq(*inst_seq)
                    .set_event_t(event_t.0)
                    .set_has_open_interest(u8::from(open_interest.is_some()))
                    .set_open_interest(open_interest.unwrap_or(0));
                dec(&mut e.set_value(), mark.value);
                Ok(e.finish())
            })?,
            MdMessage::Funding {
                inst_seq,
                event_t,
                funding,
            } => self.frame(|b| {
                let mut e = codec::FundingRateEncoder::wrap(b, 0)?;
                e.set_feed_seq(r.0)
                    .set_release_t(r.1)
                    .set_instrument(funding.instrument.0)
                    .set_inst_seq(*inst_seq)
                    .set_event_t(event_t.0);
                dec(&mut e.set_rate(), funding.rate);
                dec(&mut e.set_premium(), funding.premium);
                dec(&mut e.set_interest(), funding.interest);
                dec(&mut e.set_mark(), funding.mark);
                Ok(e.finish())
            })?,
            MdMessage::Index {
                ref_seq,
                event_t,
                index,
            } => self.frame(|b| {
                let mut e = codec::IndexValueEncoder::wrap(b, 0)?;
                e.set_feed_seq(r.0)
                    .set_release_t(r.1)
                    .set_ref_seq(*ref_seq)
                    .set_event_t(event_t.0)
                    .set_stale(u8::from(index.stale));
                dec(&mut e.set_value(), index.value);
                Ok(e.finish())
            })?,
            MdMessage::Forward {
                ref_seq,
                event_t,
                forward,
            } => self.frame(|b| {
                let mut e = codec::OptionForwardEncoder::wrap(b, 0)?;
                e.set_feed_seq(r.0)
                    .set_release_t(r.1)
                    .set_ref_seq(*ref_seq)
                    .set_event_t(event_t.0)
                    .set_expiry(forward.expiry.0);
                dec(&mut e.set_value(), forward.forward.value);
                Ok(e.finish())
            })?,
            MdMessage::Fixing {
                ref_seq,
                event_t,
                fixing,
            } => self.frame(|b| {
                let mut e = codec::FixingEncoder::wrap(b, 0)?;
                e.set_feed_seq(r.0)
                    .set_release_t(r.1)
                    .set_ref_seq(*ref_seq)
                    .set_event_t(event_t.0)
                    .set_expiry(fixing.expiry.0)
                    .set_k(fixing.k);
                dec(&mut e.set_value(), fixing.value);
                Ok(e.finish())
            })?,
            MdMessage::Settlement {
                ref_seq,
                event_t,
                expiry,
                price,
            } => self.frame(|b| {
                let mut e = codec::SettlementEncoder::wrap(b, 0)?;
                e.set_feed_seq(r.0)
                    .set_release_t(r.1)
                    .set_ref_seq(*ref_seq)
                    .set_event_t(event_t.0)
                    .set_expiry(expiry.0);
                dec(&mut e.set_price(), *price);
                Ok(e.finish())
            })?,
            MdMessage::ReleaseEnd { .. } => self.frame(|b| {
                let mut e = codec::ReleaseEndEncoder::wrap(b, 0)?;
                e.set_feed_seq(r.0).set_release_t(r.1);
                Ok(e.finish())
            })?,
            MdMessage::Sealed { .. } => return Ok(Vec::new()),
        };
        Ok(vec![f])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reader::Reader;
    use xynthex_core::orders::Side;
    use xynthex_types::Lots;

    /// A delta of 3,000 levels (more than the 2,600 one 64 KiB frame
    /// holds) goes out in parts within the limit; the reader applies them
    /// in order with one `instSeq`.
    #[test]
    fn a_large_delta_is_split_into_parts_within_the_frame_limit() {
        let levels: Vec<(Side, Ticks, Lots)> = (1..=3_000_u128)
            .map(|p| {
                (
                    if p % 2 == 0 { Side::Buy } else { Side::Sell },
                    Ticks(p),
                    Lots(1),
                )
            })
            .collect();
        let m = MdMessage::BookDelta {
            inst_seq: 1,
            instrument: InstrumentId(4),
            levels,
            queues: Vec::new(),
        };
        let mut f = Frames::default();
        let parts = f.released(&m, (7, 70), 2_048).expect("encodes");
        assert_eq!(parts.len(), 2);
        assert!(parts.iter().all(|p| p.len() <= MAX_FRAME));
        let mut r = Reader::default();
        for p in &parts {
            r.apply(p).expect("parts in order");
        }
        assert_eq!(r.books[&4].len(), 3_000);
        assert_eq!(r.inst_seq[&4], 1);
        // Out of order: the second part first is a gap.
        let mut r = Reader::default();
        assert!(r.apply(&parts[1]).is_err());
    }

    /// XM8-14: a `Mark` carries the open interest in schema version 2
    /// (`hasOpenInterest`, `openInterest`); a reader of version 1 strides
    /// over them by the block length and still reads the mark.
    #[test]
    fn a_mark_carries_its_open_interest_and_a_v1_reader_strides_over_it() {
        use ironsbe_core::decoder::SbeDecoder;
        use xynthex_core::reference::{MarkBranch, MarkEvent};
        use xynthex_types::{Decimal, SimTime};
        let mark = |oi: Option<u64>| MdMessage::Mark {
            inst_seq: 3,
            event_t: SimTime(5),
            mark: MarkEvent {
                instrument: InstrumentId(4),
                t: SimTime(5),
                value: Decimal::new(15_001, 1),
                branch: MarkBranch::Model,
                forward: None,
            },
            open_interest: oi,
        };
        for oi in [Some(7_u64), Some(0), None] {
            let mut f = Frames::default();
            let parts = f.released(&mark(oi), (9, 90), 2_048).expect("encodes");
            let [frame] = parts.as_slice() else {
                panic!("one frame")
            };
            let d = codec::MarkDecoder::decode(frame).expect("decodes");
            assert_eq!(d.inst_seq(), 3);
            let got = d
                .has_open_interest()
                .zip(d.open_interest())
                .map(|(has, v)| (has != 0).then_some(v));
            assert_eq!(got, Some(oi), "version 2 reads the open interest");
            // The same frame read by a version 1 reader: the header says 1,
            // the block length still 62; the new fields are absent and
            // the mark reads as before.
            let mut v1 = frame.clone();
            v1[6..8].copy_from_slice(&1_u16.to_le_bytes());
            let d = codec::MarkDecoder::decode(&v1).expect("a v1 reader decodes");
            assert_eq!((d.inst_seq(), d.event_t()), (3, 5));
            assert_eq!(decimal(&d.value()), Some(Decimal::new(15_001, 1)));
            assert!(d.has_open_interest().is_none() && d.open_interest().is_none());
        }
    }
}
