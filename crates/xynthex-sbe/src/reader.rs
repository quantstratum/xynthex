//! A market data reader on the generated decoders (plan XM4-13): it
//! rebuilds every book from snapshots and deltas and checks the counters
//! of 13.7 (I27) and the release rule (I19: a live message carries its
//! release's `feedSeq` and `releaseT`, before that release's
//! `ReleaseEnd`). Tests compare its books with the hub's view.

use std::collections::BTreeMap;

use ironsbe_core::decoder::SbeDecoder;
use ironsbe_core::header::MessageHeader;

use crate::codec;
use crate::encode::ticks_of;

/// What went wrong reading the stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadError {
    /// A frame that does not decode.
    Decode(u16),
    /// A counter not contiguous: `(what, expected, got)`.
    Gap(&'static str, u64, u64),
    /// A live message whose release differs from its `ReleaseEnd`.
    Release,
}

/// A book: `(side, price) -> qty`.
pub type Book = BTreeMap<(u8, u128), u64>;

/// The orders of a book: `(side, price) -> [(orderId, qty)]`, first to trade
/// first (ADR 0032).
pub type BookQueues = BTreeMap<(u8, u128), Vec<(u64, u64)>>;

/// The reader's state.
#[derive(Debug, Default, Clone)]
pub struct Reader {
    /// Books per instrument.
    pub books: BTreeMap<u32, Book>,
    /// The orders of each book, for a subscription that asked for them.
    pub queues: BTreeMap<u32, BookQueues>,
    /// `instSeq` per instrument.
    pub inst_seq: BTreeMap<u32, u64>,
    /// The feed's `defSeq`.
    pub def_seq: u64,
    /// The feed's `refSeq`.
    pub ref_seq: u64,
    /// Instruments defined.
    pub defined: BTreeMap<u32, u8>,
    /// Releases ended.
    pub releases: u64,
    /// Frames read.
    pub frames: u64,
    /// The last heartbeat or release end: `(feedSeq, releaseT)`.
    pub last: (u64, u64),
    live: Vec<(u64, u64)>,
    /// The delta in parts being read: `(instrument, instSeq, last part)`.
    delta_part: Option<(u32, u64, u32)>,
}

macro_rules! dec {
    ($t:ty, $f:expr) => {
        <$t>::decode($f).map_err(|_| ReadError::Decode(<$t>::TEMPLATE_ID))?
    };
}

impl Reader {
    fn next(&mut self, id: u32, got: u64) -> Result<(), ReadError> {
        let held = self.inst_seq.entry(id).or_insert(0);
        if got != *held + 1 {
            return Err(ReadError::Gap("instSeq", *held + 1, got));
        }
        *held = got;
        Ok(())
    }

    /// Applies one server frame; returns its template id.
    ///
    /// # Errors
    ///
    /// [`ReadError`] for a frame that does not decode, a gap, or a live
    /// message outside its release.
    #[allow(clippy::too_many_lines)] // one arm per template
    pub fn apply(&mut self, frame: &[u8]) -> Result<u16, ReadError> {
        self.frames += 1;
        if frame.len() < MessageHeader::ENCODED_LENGTH {
            return Err(ReadError::Decode(0));
        }
        let t = MessageHeader::wrap(frame, 0).template_id;
        match t {
            codec::InstrumentDefinitionDecoder::TEMPLATE_ID => {
                let d = dec!(codec::InstrumentDefinitionDecoder, frame);
                let id = d.instrument();
                if !self.defined.contains_key(&id) {
                    self.books.entry(id).or_default();
                    self.inst_seq.entry(id).or_insert(0);
                }
                self.defined.insert(id, d.status());
                self.def_seq = self.def_seq.max(d.def_seq());
            }
            codec::InstrumentStatusDecoder::TEMPLATE_ID => {
                let d = dec!(codec::InstrumentStatusDecoder, frame);
                if d.def_seq() != self.def_seq + 1 {
                    return Err(ReadError::Gap("defSeq", self.def_seq + 1, d.def_seq()));
                }
                self.def_seq = d.def_seq();
                self.defined.insert(d.instrument(), d.status());
                self.live.push((d.feed_seq(), d.release_t()));
            }
            codec::DefinitionsEndDecoder::TEMPLATE_ID => {
                let d = dec!(codec::DefinitionsEndDecoder, frame);
                self.def_seq = d.def_seq();
            }
            codec::BookSnapshotDecoder::TEMPLATE_ID => {
                let d = dec!(codec::BookSnapshotDecoder, frame);
                let id = d.instrument();
                let book = self.books.entry(id).or_default();
                if d.part() == 0 {
                    book.clear();
                    self.queues.remove(&id);
                }
                for l in d.levels().map_err(|_| ReadError::Decode(t))? {
                    let l = l.map_err(|_| ReadError::Decode(t))?;
                    book.insert((l.side(), ticks_of(&l.price())), l.qty());
                }
                self.inst_seq.insert(id, d.inst_seq());
            }
            codec::BookDeltaDecoder::TEMPLATE_ID => {
                let d = dec!(codec::BookDeltaDecoder, frame);
                let id = d.instrument();
                // A large delta comes in parts with one `instSeq`: the first
                // part moves the counter, the next ones follow in order.
                if d.part() == 0 {
                    self.next(id, d.inst_seq())?;
                } else if self.delta_part != Some((id, d.inst_seq(), d.part() - 1)) {
                    return Err(ReadError::Gap("delta part", u64::from(d.part()), 0));
                }
                self.delta_part = (d.last_part() == 0).then_some((id, d.inst_seq(), d.part()));
                let book = self.books.entry(id).or_default();
                for l in d.levels().map_err(|_| ReadError::Decode(t))? {
                    let l = l.map_err(|_| ReadError::Decode(t))?;
                    let key = (l.side(), ticks_of(&l.price()));
                    // Its orders, if asked for, follow in `BookOrders`.
                    if let Some(q) = self.queues.get_mut(&id) {
                        q.remove(&key);
                    }
                    if l.qty() == 0 {
                        book.remove(&key);
                    } else {
                        book.insert(key, l.qty());
                    }
                }
                self.live.push((d.feed_seq(), d.release_t()));
            }
            codec::BookOrdersDecoder::TEMPLATE_ID => {
                let d = dec!(codec::BookOrdersDecoder, frame);
                let id = d.instrument();
                let at = self.inst_seq.get(&id).copied().unwrap_or(0);
                if d.inst_seq() != at {
                    return Err(ReadError::Gap("orders instSeq", at, d.inst_seq()));
                }
                let queues = self.queues.entry(id).or_default();
                for o in d.orders().map_err(|_| ReadError::Decode(t))? {
                    let o = o.map_err(|_| ReadError::Decode(t))?;
                    queues
                        .entry((o.side(), ticks_of(&o.price())))
                        .or_default()
                        .push((o.order_id(), o.qty()));
                }
            }
            codec::TradeDecoder::TEMPLATE_ID => {
                let d = dec!(codec::TradeDecoder, frame);
                self.next(d.instrument(), d.inst_seq())?;
                self.live.push((d.feed_seq(), d.release_t()));
            }
            codec::MarkDecoder::TEMPLATE_ID => {
                let d = dec!(codec::MarkDecoder, frame);
                self.next(d.instrument(), d.inst_seq())?;
                self.live.push((d.feed_seq(), d.release_t()));
            }
            codec::FundingRateDecoder::TEMPLATE_ID => {
                let d = dec!(codec::FundingRateDecoder, frame);
                self.next(d.instrument(), d.inst_seq())?;
                self.live.push((d.feed_seq(), d.release_t()));
            }
            codec::IndexValueDecoder::TEMPLATE_ID => {
                let d = dec!(codec::IndexValueDecoder, frame);
                self.reference(d.ref_seq())?;
                self.live.push((d.feed_seq(), d.release_t()));
            }
            codec::OptionForwardDecoder::TEMPLATE_ID => {
                let d = dec!(codec::OptionForwardDecoder, frame);
                self.reference(d.ref_seq())?;
                self.live.push((d.feed_seq(), d.release_t()));
            }
            codec::FixingDecoder::TEMPLATE_ID => {
                let d = dec!(codec::FixingDecoder, frame);
                self.reference(d.ref_seq())?;
                self.live.push((d.feed_seq(), d.release_t()));
            }
            codec::SettlementDecoder::TEMPLATE_ID => {
                let d = dec!(codec::SettlementDecoder, frame);
                self.reference(d.ref_seq())?;
                self.live.push((d.feed_seq(), d.release_t()));
            }
            codec::RefSnapshotDecoder::TEMPLATE_ID => {
                let d = dec!(codec::RefSnapshotDecoder, frame);
                self.ref_seq = d.ref_seq();
            }
            codec::ReleaseEndDecoder::TEMPLATE_ID => {
                let d = dec!(codec::ReleaseEndDecoder, frame);
                let end = (d.feed_seq(), d.release_t());
                if self.live.drain(..).any(|l| l != end) || end.0 <= self.last.0 {
                    return Err(ReadError::Release);
                }
                self.last = end;
                self.releases += 1;
            }
            codec::HeartbeatDecoder::TEMPLATE_ID => {
                let d = dec!(codec::HeartbeatDecoder, frame);
                self.last = self.last.max((d.feed_seq(), d.release_t()));
            }
            codec::MdLogonAckDecoder::TEMPLATE_ID
            | codec::SubscribeAckDecoder::TEMPLATE_ID
            | codec::SubscribeRejectDecoder::TEMPLATE_ID
            | codec::MdLogonRejectDecoder::TEMPLATE_ID
            | codec::RunEndedDecoder::TEMPLATE_ID
            | codec::RunStatusDecoder::TEMPLATE_ID => {}
            other => return Err(ReadError::Decode(other)),
        }
        Ok(t)
    }

    fn reference(&mut self, got: u64) -> Result<(), ReadError> {
        if got != self.ref_seq + 1 {
            return Err(ReadError::Gap("refSeq", self.ref_seq + 1, got));
        }
        self.ref_seq = got;
        Ok(())
    }
}
