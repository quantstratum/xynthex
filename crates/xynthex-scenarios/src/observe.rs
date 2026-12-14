//! What an observer of a run's external feed should hold, from the run's
//! tape alone (XM4-20, X-M4 gate items 4 and 7): the last input a release
//! covers, by the driver's own feed rule over a replay, and the core's
//! books after an input. Independent of the hub, so a client's books are
//! checked against the tape, not against the code that sent them.

use std::collections::BTreeMap;
use std::path::Path;

use xynthex_driver::external::ExternalFeed;
use xynthex_types::{InstrumentId, SimTime};

use crate::rfull::{RFullConfig, replay_visiting_inputs};
use crate::run_files::{RunFileError, read_unverified_inputs};

/// A book as the WS client models hold it: `(side, price) -> qty`, side
/// named as on the wire.
pub type Book = BTreeMap<(String, u128), u64>;

/// The last input of `dir`'s tape that feed `feed`'s release at `at`
/// covers: the feed's schedule rebuilt by the driver's own rule over a
/// replay of the tape (a function of the manifest and the tape alone).
/// `None` if no release of the feed lands on `at`.
///
/// # Errors
///
/// The tape could not be read or replayed.
pub fn release_seq_at(
    dir: &Path,
    cfg: &RFullConfig,
    feed: u32,
    at: SimTime,
) -> Result<Option<u64>, RunFileError> {
    let Some(spec) = cfg.external_feeds.iter().find(|f| f.id == feed) else {
        return Ok(None);
    };
    let mut schedule = ExternalFeed::new(spec, cfg.seed);
    let recorded = read_unverified_inputs(dir)?;
    let outputs = std::cell::RefCell::new(Vec::new());
    let mut failed = false;
    replay_visiting_inputs(
        cfg,
        &recorded,
        |_, _, o| outputs.borrow_mut().push(o.clone()),
        |seq, t, _| {
            let outs = std::mem::take(&mut *outputs.borrow_mut());
            failed |= schedule.on_outputs(t, seq, outs.iter()).is_err();
        },
    )?;
    if failed {
        return Ok(None);
    }
    Ok(schedule.release_seq(at))
}

/// The core's books after input `seq` of `dir`'s tape, by instrument:
/// every instrument listed by then, expired ones included (a released
/// book is empty).
///
/// # Errors
///
/// The tape could not be read or replayed.
pub fn books_after(
    dir: &Path,
    cfg: &RFullConfig,
    seq: u64,
) -> Result<BTreeMap<u32, Book>, RunFileError> {
    let recorded = read_unverified_inputs(dir)?;
    let mut books = BTreeMap::new();
    let mut failed: Option<String> = None;
    replay_visiting_inputs(
        cfg,
        &recorded,
        |_, _, _| {},
        |s, _, venue| {
            if s != seq {
                return;
            }
            let router = venue.exchange().exchange().router();
            // Every instrument listed by then: the router's slots (ids are
            // dense from 0, one per listing), expired ones included; a
            // released book holds no level.
            for id in (0..router.len()).filter_map(|i| u32::try_from(i).ok()) {
                let Some(slot) = router.slot(InstrumentId(id)) else {
                    continue;
                };
                let levels = if matches!(slot.book, xynthex_core::router::Book::Released(_)) {
                    Vec::new()
                } else {
                    match slot.book.levels() {
                        Ok(levels) => levels,
                        Err(e) => {
                            failed.get_or_insert(format!("instrument {id}: no levels: {e:?}"));
                            continue;
                        }
                    }
                };
                let book: Book = levels
                    .into_iter()
                    .map(|(side, price, qty)| {
                        (
                            (xynthex_ws::view::side_name(side).to_owned(), price.0),
                            qty.0,
                        )
                    })
                    .collect();
                books.insert(id, book);
            }
        },
    )?;
    match failed {
        Some(why) => Err(RunFileError::Io(why)),
        None => Ok(books),
    }
}
