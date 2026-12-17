//! The writer thread and the sender the REST view holds
//! (`docs/design/history-store.md` sections 2 and 8).

use crate::{AccountItem, HistoryError, Release, Settings, Status, Store};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError, sync_channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// What the writer is handed: a release of the history feed, or the
/// accounts' rows from the hub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Item {
    /// A release of the history feed.
    Release(Release),
    /// Accounts' fills, cash rows or a run mark.
    Account(AccountItem),
}

/// What the REST view and the hub hold: sends never wait.
#[derive(Debug, Clone)]
pub struct HistorySender {
    /// `None` for a store that did not open.
    tx: Option<SyncSender<Item>>,
    status: Arc<Status>,
}

impl HistorySender {
    /// Hands a release to the writer; on a full channel (or a writer
    /// gone) it is dropped and counted, and the writer records a gap.
    pub fn send(&self, r: Release) {
        let Some(tx) = &self.tx else {
            return;
        };
        match tx.try_send(Item::Release(r)) {
            Ok(()) => {}
            Err(TrySendError::Full(i) | TrySendError::Disconnected(i)) => self.dropped(&i),
        }
    }

    /// Hands the accounts' rows (or a run mark) to the writer; on a full
    /// channel they are dropped and counted (`account_dropped`).
    pub fn send_account(&self, a: AccountItem) {
        let Some(tx) = &self.tx else {
            return;
        };
        if let Err(TrySendError::Full(i) | TrySendError::Disconnected(i)) =
            tx.try_send(Item::Account(a))
        {
            self.dropped(&i);
        }
    }

    fn dropped(&self, i: &Item) {
        match i {
            // Placed as a gap where it was (section 8).
            Item::Release(r) => self.status.drop_release(r.release_t),
            Item::Account(_) => {
                self.status.account_dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// Hands a release to the writer, waiting while the channel is full
    /// (a rebuild: nothing may be dropped).
    pub fn send_wait(&self, r: Release) {
        let Some(tx) = &self.tx else {
            return;
        };
        if let Err(e) = tx.send(Item::Release(r)) {
            self.dropped(&e.0);
        }
    }

    /// The sender of a store that did not open: it writes nothing, and its
    /// status says `failed` with `e` (the run goes on without the store).
    #[must_use]
    pub fn not_opened(e: &HistoryError) -> Self {
        Self {
            tx: None,
            status: Arc::new(Status::not_opened(e)),
        }
    }

    /// The store opened: its routes answer.
    #[must_use]
    pub fn opened(&self) -> bool {
        self.status.opened.load(Ordering::Relaxed)
    }

    /// The history feed's view applied the run's `Sealed`.
    pub fn mark_sealed(&self) {
        self.status.sealed.store(true, Ordering::Relaxed);
    }

    /// The writer's status.
    #[must_use]
    pub fn status(&self) -> &Arc<Status> {
        &self.status
    }
}

/// The writer thread: joined after every sender is dropped.
#[derive(Debug)]
pub struct WriterHandle {
    thread: JoinHandle<()>,
    status: Arc<Status>,
}

impl WriterHandle {
    /// The writer's status.
    #[must_use]
    pub fn status(&self) -> &Arc<Status> {
        &self.status
    }

    /// Waits for the writer to commit and close (every sender dropped).
    pub fn join(self) {
        let _ = self.thread.join();
    }

    /// Stops the writer even while senders remain: what the channel holds
    /// is written, the store committed and closed (marked clean).
    pub fn close(self) {
        self.status.stop.store(true, Ordering::Relaxed);
        self.join();
    }

    /// As [`Self::close`], waiting at most `bound` for the writer (a hung
    /// disk does not hang the end of the run): true when it ended.
    #[must_use]
    pub fn close_within(self, bound: Duration) -> bool {
        self.status.stop.store(true, Ordering::Relaxed);
        let until = Instant::now() + bound;
        while !self.thread.is_finished() {
            if Instant::now() >= until {
                eprintln!("history: the writer did not end within {bound:?}: left running");
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = self.thread.join();
        true
    }

    /// The run ended before the history feed's view applied its `Sealed`:
    /// the store records a `shutdown` gap to `end_t` when it closes.
    pub fn cut_at(&self, end_t: u64) {
        self.status.cut_at.store(end_t.max(1), Ordering::Relaxed);
    }
}

/// Opens the store and starts its writer.
///
/// # Errors
///
/// The store cannot be opened.
pub fn spawn(settings: Settings) -> Result<(HistorySender, WriterHandle), HistoryError> {
    let status = Arc::new(Status::default());
    let store = Store::open(settings.clone(), Arc::clone(&status))?;
    let (tx, rx) = sync_channel(settings.queue.max(1));
    let st = Arc::clone(&status);
    let thread = std::thread::Builder::new()
        .name("history-writer".into())
        .spawn(move || {
            // A panic stops the writer like an error: the status says
            // `failed` instead of `ok`, and the drops after it are counted.
            let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run(store, &rx, &settings, &st);
            }));
            if let Err(p) = ran {
                let what = p
                    .downcast_ref::<&str>()
                    .map(|s| (*s).to_owned())
                    .or_else(|| p.downcast_ref::<String>().cloned())
                    .unwrap_or_default();
                fail(
                    &st,
                    &HistoryError::Corrupt(format!("the writer panicked: {what}")),
                );
            }
        })
        .map_err(|e| HistoryError::Corrupt(format!("the writer thread: {e}")))?;
    Ok((
        HistorySender {
            tx: Some(tx),
            status: Arc::clone(&status),
        },
        WriterHandle { thread, status },
    ))
}

fn fail(status: &Status, e: &HistoryError) {
    eprintln!("history: the writer stopped: {e}");
    *status
        .failed
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(e.to_string());
}

fn apply(store: &mut Store, item: &Item) -> Result<(), HistoryError> {
    match item {
        Item::Release(r) => store.apply(r),
        Item::Account(a) => store.apply_account(a),
    }
}

fn run(mut store: Store, rx: &Receiver<Item>, settings: &Settings, status: &Status) {
    let every = Duration::from_millis(settings.commit_ms.max(1));
    let mut committed = Instant::now();
    let mut failed = false;
    loop {
        let next = rx.recv_timeout(every.saturating_sub(committed.elapsed()));
        match next {
            Ok(r) => {
                if !failed && let Err(e) = apply(&mut store, &r) {
                    fail(status, &e);
                    failed = true;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if status.stop.load(Ordering::Relaxed) {
            while let Ok(r) = rx.try_recv() {
                if !failed && let Err(e) = apply(&mut store, &r) {
                    fail(status, &e);
                    failed = true;
                }
            }
            break;
        }
        if !failed && (committed.elapsed() >= every || store.pending() >= settings.commit_releases)
        {
            if let Err(e) = store.commit() {
                fail(status, &e);
                failed = true;
            }
            committed = Instant::now();
        }
    }
    if !failed && let Err(e) = store.close() {
        fail(status, &e);
    }
}
