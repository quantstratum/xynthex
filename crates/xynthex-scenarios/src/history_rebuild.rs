//! `xynthex history rebuild` (XM9-M1b, `docs/design/history-store.md`
//! section 9): a history store from closed run directories, by replaying
//! each run's inputs through the history feed's view as the edge applies
//! it. Bars are by event time, so the store equals the live one wherever
//! the live writer dropped nothing.

use crate::rfull::replay_visiting_inputs;
use crate::run_files::{read_unverified_inputs, rfull_config_of};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use xynthex_core::venue::VenueOutput;
use xynthex_gateway::feeds::FeedView;
use xynthex_tape::manifest::Manifest;
use xynthex_ws::view::{HistoryOut, RestView};

/// Trades a rebuild's view keeps (it serves no REST).
const TRADES_KEPT: usize = 1;

/// Writes `runs`, in order, into the store at `db` with `feed`'s release
/// schedule (the run's first external feed when `None`). Returns the
/// releases written. A store that already holds rows is refused unless
/// `force`: a run replayed into it would read as time going back and
/// start a segment over the store's history (deploy.md: rebuild into a
/// new file with serve stopped, then swap it in). The default retention;
/// [`rebuild_with`] takes the serve's.
///
/// # Errors
///
/// A store that holds rows (without `force`), a run directory that does
/// not read, a feed the run does not have, or a store that fails.
pub fn rebuild(db: &Path, runs: &[PathBuf], feed: Option<u32>, force: bool) -> Result<u64, String> {
    rebuild_with(db, runs, feed, force, None)
}

/// [`rebuild`] with the serve configuration's `history.retention` (the
/// default when `None`), so the
/// rebuild ages the rows the live writer aged (both trigger a pass on
/// event time).
///
/// # Errors
///
/// As [`rebuild`].
pub fn rebuild_with(
    db: &Path,
    runs: &[PathBuf],
    feed: Option<u32>,
    force: bool,
    retention: Option<xynthex_history::Retention>,
) -> Result<u64, String> {
    if !force && !xynthex_history::is_empty(db).map_err(|e| format!("{}: {e}", db.display()))? {
        return Err(format!(
            "{} holds rows: rebuild into a new file (or pass --force)",
            db.display()
        ));
    }
    let mut settings = xynthex_history::Settings::at(db.to_owned());
    settings.retention = retention.unwrap_or_default();
    let (sender, writer) =
        xynthex_history::spawn(settings).map_err(|e| format!("{}: {e}", db.display()))?;
    let status = Arc::clone(sender.status());
    for dir in runs {
        let at = |e: &dyn std::fmt::Debug| format!("{}: {e:?}", dir.display());
        let bytes = std::fs::read(dir.join(xynthex_tape::run::MANIFEST)).map_err(|e| at(&e))?;
        let (manifest, _) = Manifest::from_file(&bytes).map_err(|e| at(&e))?;
        let cfg = rfull_config_of(&manifest).map_err(|e| at(&e))?;
        let recorded = read_unverified_inputs(dir).map_err(|e| at(&e))?;
        let spec = match feed {
            None => cfg.external_feeds.first(),
            Some(id) => cfg.external_feeds.iter().find(|f| f.id == id),
        }
        .ok_or_else(|| at(&"no such feed"))?;
        let mut source = FeedView::new(spec, TRADES_KEPT);
        let state = (*source.snapshot()).clone();
        let mut view = RestView::new(state, TRADES_KEPT).with_history(HistoryOut {
            sender: sender.clone(),
            run_id: manifest.run.run_id.clone(),
            run_start: cfg.start.0,
            wait: true,
        });
        let outs: std::cell::RefCell<Vec<VenueOutput>> = std::cell::RefCell::default();
        replay_visiting_inputs(
            &cfg,
            &recorded,
            |_, _, o| outs.borrow_mut().push(o.clone()),
            |seq, t, _| {
                let mut held = outs.borrow_mut();
                source.on_committed(seq, t, held.iter());
                held.clear();
                for m in source.release(seq, t) {
                    view.push(m);
                }
            },
        )
        .map_err(|e| at(&e))?;
    }
    drop(sender);
    writer.join();
    if let Some(e) = status.failure() {
        return Err(e);
    }
    Ok(status.written.load(std::sync::atomic::Ordering::Relaxed))
}
