//! The run as the metrics read it: each input of the input tape with the
//! outputs it produced (DES-METRICS section 2, "Inputs"), and the state the
//! output tape alone rebuilds from them (books, reference prices).

use std::collections::BTreeMap;
use xynthex_agents::arbitrageur::{BookTop, StrikeTerms};
use xynthex_core::ledger::JournalEntry;
use xynthex_core::ledger::collateral::CollateralView;
use xynthex_core::orders::Side;
use xynthex_core::outputs::CoreOutput;
use xynthex_core::venue::{VenueInput, VenueOutput, VenueStep};
use xynthex_types::{Decimal, InstrumentId, Lots, SimTime, Ticks};

use crate::MetricsError;
use crate::parity::{ChainReport, GateParams, ParityReport};

/// One input of the run and the outputs it produced, in tape order.
#[derive(Debug, Clone, Copy)]
pub struct Step<'a> {
    /// The input's sequence number.
    pub seq: u64,
    /// The input's instant.
    pub t: SimTime,
    /// The input (from `inputs.xt`).
    pub input: &'a VenueInput,
    /// Its outputs (from `outputs.xt`), in output index order.
    pub outputs: &'a [VenueOutput],
    /// Its journal entries (the journal frames of `outputs.xt`, CORE 10.2).
    pub journal: &'a [JournalEntry],
}

/// The journal frames of each input: an entry follows the first input at or
/// after its seq, as the tape writer places it, so the endowments of seq 0
/// belong to the first input. `seqs` are the inputs' sequence numbers in
/// order, `journal` the entries in tape order.
///
/// # Errors
///
/// [`MetricsError::JournalAfterLastInput`] for an entry after the last
/// input.
pub fn journal_by_input(
    seqs: impl IntoIterator<Item = u64>,
    journal: &[JournalEntry],
) -> Result<Vec<&[JournalEntry]>, MetricsError> {
    let mut groups = Vec::new();
    let mut rest = journal;
    for seq in seqs {
        let n = rest.iter().take_while(|e| e.seq.get() <= seq).count();
        let (head, tail) = rest.split_at(n);
        groups.push(head);
        rest = tail;
    }
    if rest.is_empty() {
        Ok(groups)
    } else {
        Err(MetricsError::JournalAfterLastInput)
    }
}

/// The L2 books, rebuilt from the `Level` outputs alone.
#[derive(Debug, Clone, Default)]
pub struct Books {
    levels: BTreeMap<(InstrumentId, bool), BTreeMap<Ticks, Lots>>,
}

impl Books {
    /// Applies the `Level` outputs of `outputs`.
    pub fn apply(&mut self, outputs: &[VenueOutput]) {
        for o in outputs {
            if let VenueOutput::Core(CoreOutput::Level(d)) = o {
                let side = self
                    .levels
                    .entry((d.instrument, d.side == Side::Buy))
                    .or_default();
                if d.qty.get() == 0 {
                    side.remove(&d.price);
                } else {
                    side.insert(d.price, d.qty);
                }
            }
        }
    }

    /// The top of `id`'s book.
    #[must_use]
    pub fn top(&self, id: InstrumentId) -> BookTop {
        let bid = self
            .levels
            .get(&(id, true))
            .and_then(|l| l.last_key_value())
            .map(|(p, q)| (*p, *q));
        let ask = self
            .levels
            .get(&(id, false))
            .and_then(|l| l.first_key_value())
            .map(|(p, q)| (*p, *q));
        BookTop { bid, ask }
    }
}

/// What the parity metrics of one chain need besides the tape: the gate
/// parameters, the chain's strike terms, and `D(t, T)` from the manifest
/// rate (DES-METRICS section 6, "Records").
#[derive(Debug, Clone)]
pub struct ParityChain {
    /// The chain's expiry `T`.
    pub expiry: SimTime,
    /// The chain has a dated future of its expiry and a declared
    /// arbitrageur: it has applicable views. Without them, the strike
    /// terms' future leg is not read.
    pub gated: bool,
    /// The declared parameters.
    pub params: GateParams,
    /// The chain's strikes.
    pub strikes: Vec<StrikeTerms>,
    /// Each strike's listing instant: it is sampled from then on.
    pub listed_at: Vec<SimTime>,
    /// `D(t, T)` at the manifest rate, of `t` and the expiry.
    pub discount: fn(SimTime, SimTime) -> Decimal,
}

/// The parity metrics of `chain`, from the tape alone: the books from the
/// `Level` outputs, the chain's forward from the `Mark` outputs of its
/// options, the index from the `Index` outputs, sampled at every collateral
/// step with its `Collateral` views. Executions are an agent's records, not
/// the tape's, and stay zero.
#[must_use]
pub fn parity<'a>(steps: impl IntoIterator<Item = Step<'a>>, chain: &ParityChain) -> ParityReport {
    let mut report = ParityReport::default();
    let mut books = Books::default();
    let mut forward = None;
    let mut index = Decimal::ZERO;
    let options: std::collections::BTreeSet<InstrumentId> = chain
        .strikes
        .iter()
        .flat_map(|s| [s.call.instrument, s.put.instrument])
        .collect();
    for step in steps {
        books.apply(step.outputs);
        for o in step.outputs {
            match o {
                VenueOutput::Mark(m) if options.contains(&m.instrument) => {
                    if let Some(f) = m.forward {
                        forward = Some(f.value);
                    }
                }
                VenueOutput::Index(i) => index = i.value,
                _ => {}
            }
        }
        if matches!(step.input, VenueInput::Step(VenueStep::Collateral)) {
            let views: Vec<CollateralView> = step
                .outputs
                .iter()
                .filter_map(|o| match o {
                    VenueOutput::Collateral(v) => Some(*v),
                    _ => None,
                })
                .collect();
            let listed: Vec<StrikeTerms> = chain
                .strikes
                .iter()
                .zip(&chain.listed_at)
                .filter(|(_, at)| **at <= step.t)
                .map(|(k, _)| *k)
                .collect();
            report.sample_chain(
                &chain.params,
                chain.gated,
                step.t,
                &|id| books.top(id),
                &listed,
                forward,
                (chain.discount)(step.t, chain.expiry),
                index,
                &views,
            );
        }
    }
    report
}

/// The parity report of every chain in `chains`, each from its own pass
/// over the run (DES-METRICS 6), in the order given.
pub fn parity_chains<'a, I>(steps: impl Fn() -> I, chains: &[ParityChain]) -> Vec<ChainReport>
where
    I: IntoIterator<Item = Step<'a>>,
{
    chains
        .iter()
        .map(|c| ChainReport {
            expiry: c.expiry,
            gated: c.gated,
            report: parity(steps(), c),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use xynthex_core::outputs::LevelDelta;

    fn level(side: Side, price: u128, qty: u64) -> VenueOutput {
        VenueOutput::Core(CoreOutput::Level(LevelDelta {
            instrument: InstrumentId(3),
            side,
            price: Ticks(price),
            qty: Lots(qty),
        }))
    }

    #[test]
    fn the_books_keep_the_best_levels() {
        let mut books = Books::default();
        books.apply(&[
            level(Side::Buy, 10, 2),
            level(Side::Buy, 11, 1),
            level(Side::Sell, 13, 4),
            level(Side::Sell, 12, 3),
        ]);
        let top = books.top(InstrumentId(3));
        assert_eq!(top.bid, Some((Ticks(11), Lots(1))));
        assert_eq!(top.ask, Some((Ticks(12), Lots(3))));
        books.apply(&[level(Side::Buy, 11, 0), level(Side::Sell, 12, 0)]);
        let top = books.top(InstrumentId(3));
        assert_eq!(top.bid, Some((Ticks(10), Lots(2))));
        assert_eq!(top.ask, Some((Ticks(13), Lots(4))));
        assert_eq!(books.top(InstrumentId(4)), BookTop::default());
    }
}
