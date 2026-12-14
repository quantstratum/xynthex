//! The store against the design (`docs/design/history-store.md`): the
//! fold at every level, runs that continue or go back in time, gaps,
//! retention, a reopen, and the reads.

use rust_decimal::Decimal;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use xynthex_history::{
    Bar, Event, Listing, NS, Reader, Release, Sel, Settings, Status, Store, bucket, fold, spawn,
};

fn path(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("xynthex-history-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    dir.join("history.db")
}

fn listing(symbol: &str, kind: &str, expiry: u64, tick: &str) -> Event {
    Event::Listed(Box::new(Listing {
        symbol: symbol.into(),
        kind: kind.into(),
        underlying: "XYZ".into(),
        quote: "USDC".into(),
        expiry,
        strike: None,
        put_call: "None".into(),
        tick: tick.into(),
        lot: "0.01".into(),
        contract_size: "1".into(),
        settlement: "USDC".into(),
        min_qty: 1,
        max_qty: 1_000,
        fee_schedule: 0,
        listing_time: 0,
        settlement_window: None,
        t: 0,
        id: 1,
    }))
}

fn trade(symbol: &str, t: u64, price: u128, qty: u64) -> Event {
    Event::Trade {
        symbol: symbol.into(),
        t,
        price,
        qty,
    }
}

fn release(run: &str, start: u64, t: u64, events: Vec<Event>) -> Release {
    Release {
        run_id: run.into(),
        run_start: start,
        release_t: t,
        events,
    }
}

fn open(p: &Path) -> (Store, Arc<Status>) {
    let status = Arc::new(Status::default());
    (
        Store::open(Settings::at(p.to_path_buf()), Arc::clone(&status)).expect("open"),
        status,
    )
}

/// `(t, price, qty)` trades of one symbol, in one release each.
fn trades() -> Vec<(u64, u128, u64)> {
    (0..500u64)
        .filter(|n| n % 7 != 3)
        .map(|n| {
            (
                n * 9 * NS + n * 1_000,
                u128::from(100 + n * 13 % 17),
                1 + n % 5,
            )
        })
        .collect()
}

fn expected(tr: &[(u64, u128, u64)], tf: u64) -> Vec<Bar> {
    let ones: Vec<Bar> = tr
        .iter()
        .map(|(t, p, q)| Bar::first(bucket(*t, 1), u64::try_from(*p).unwrap(), *q))
        .collect();
    fold(&fold(&ones, 1), tf)
}

#[test]
fn every_level_is_the_fold_of_the_trades_even_across_runs() {
    let p = path("fold");
    let (mut s, _) = open(&p);
    let tr = trades();
    s.apply(&release(
        "a",
        0,
        0,
        vec![listing("XYZ-PERP", "Perpetual", 0, "0.5")],
    ))
    .unwrap();
    // Two runs, the second continuing the first mid minute.
    let half = tr.len() / 2;
    let second_start = tr[half].0;
    for (n, (t, pr, q)) in tr.iter().enumerate() {
        let (run, start) = if n < half {
            ("a", 0)
        } else {
            ("b", second_start)
        };
        s.apply(&release(
            run,
            start,
            *t + 1,
            vec![trade("XYZ-PERP", *t, *pr, *q)],
        ))
        .unwrap();
        if n % 37 == 0 {
            s.commit().unwrap();
        }
    }
    s.close().unwrap();
    let r = Reader::new(&p);
    for tf in [1, 5, 60, 300, 3_600, 14_400, 86_400] {
        let got = r.candles("XYZ-PERP", tf, 0, u64::MAX, 2_000).unwrap();
        assert_eq!(got.bars, expected(&tr, tf), "tf {tf}");
        assert!(!got.older);
    }
    assert!(
        r.gaps(0, u64::MAX).unwrap().is_empty(),
        "no gap with continuity"
    );
}

#[test]
fn a_reopened_store_continues_the_open_bar() {
    let p = path("reopen");
    let tr = [(10 * NS, 10, 1), (20 * NS, 12, 1), (30 * NS, 9, 2)];
    {
        let (mut s, _) = open(&p);
        s.apply(&release(
            "a",
            0,
            11 * NS,
            vec![trade("S", tr[0].0, tr[0].1, tr[0].2)],
        ))
        .unwrap();
        s.close().unwrap();
    }
    let (mut s, _) = open(&p);
    for (t, pr, q) in &tr[1..] {
        s.apply(&release("a", 0, *t + 1, vec![trade("S", *t, *pr, *q)]))
            .unwrap();
    }
    s.close().unwrap();
    let got = Reader::new(&p).candles("S", 60, 0, u64::MAX, 10).unwrap();
    assert_eq!(got.bars, expected(&tr, 60));
}

#[test]
fn a_store_not_closed_records_a_crash_gap() {
    let p = path("crash");
    {
        let (mut s, _) = open(&p);
        s.apply(&release("a", 0, 5 * NS, vec![trade("S", 4 * NS, 10, 1)]))
            .unwrap();
        s.commit().unwrap();
        // Dropped without `close`: as a killed process.
    }
    let (mut s, _) = open(&p);
    s.apply(&release("a", 0, 9 * NS, vec![trade("S", 8 * NS, 11, 1)]))
        .unwrap();
    s.close().unwrap();
    let r = Reader::new(&p);
    let gaps = r.gaps(0, u64::MAX).unwrap();
    assert_eq!(gaps.len(), 1);
    assert_eq!(
        (gaps[0].from, gaps[0].to, gaps[0].reason.as_str()),
        (5 * NS, 9 * NS, "crash")
    );
    assert_eq!(r.candles("S", 1, 0, u64::MAX, 10).unwrap().bars.len(), 2);
}

#[test]
fn time_going_back_starts_a_segment_and_warns_when_it_repeats() {
    let p = path("restart");
    let (mut s, status) = open(&p);
    // Run a: trades at 0..=150 s. Run b starts at 90.5 s (no continuity).
    for n in 0..=150u64 {
        s.apply(&release(
            "a",
            0,
            n * NS + 1,
            vec![trade("S", n * NS, 10, 1)],
        ))
        .unwrap();
    }
    let start = 90 * NS + NS / 2;
    s.apply(&release(
        "b",
        start,
        start + 1,
        vec![trade("S", start, 20, 5)],
    ))
    .unwrap();
    s.commit().unwrap();
    let r = Reader::new(&p);
    let ones = r.candles("S", 1, 0, u64::MAX, 2_000).unwrap().bars;
    assert_eq!(
        ones.len(),
        91,
        "0..=89 s kept, the 90 s bar is the new run's"
    );
    assert_eq!(ones.last().unwrap().volume, 5);
    // The minute 60..120 is 60..89 of run a, then run b's trade.
    let minutes = r.candles("S", 60, 0, u64::MAX, 10).unwrap().bars;
    assert_eq!(minutes.len(), 2);
    assert_eq!((minutes[1].volume, minutes[1].trades), (30 + 5, 31));
    let gaps = r.gaps(0, u64::MAX).unwrap();
    assert_eq!(gaps[0].reason, "restart");
    // Run a's timeline is kept whole, as its own segment.
    let a = r.seeing(Sel::Segment(0));
    let kept = a.candles("S", 1, 0, u64::MAX, 2_000).unwrap().bars;
    assert_eq!(kept.len(), 151, "nothing deleted");
    assert!(kept.iter().all(|b| b.volume == 1));
    assert_eq!(r.segment().unwrap(), 1);
    assert_eq!(status.restart_streak.load(Ordering::Relaxed), 1);
    assert_eq!(status.state(), "ok");
    // Two more runs that go back: the third in a row warns.
    s.apply(&release("c", NS, NS + 1, vec![])).unwrap();
    s.apply(&release(
        "c",
        NS,
        200 * NS,
        vec![trade("S", 199 * NS, 1, 1)],
    ))
    .unwrap();
    s.apply(&release("d", NS, NS + 1, vec![])).unwrap();
    assert_eq!(status.restart_streak.load(Ordering::Relaxed), 3);
    assert_eq!(status.state(), "warning");
    // A run that continues clears it.
    s.apply(&release("e", 500 * NS, 500 * NS, vec![])).unwrap();
    assert_eq!(status.state(), "ok");
    s.close().unwrap();
}

#[test]
fn retention_by_kind_and_level() {
    let p = path("retention");
    let (mut s, _) = open(&p);
    let day = 86_400 * NS;
    let expiry = 2 * day;
    s.apply(&release(
        "a",
        0,
        0,
        vec![
            listing("PERP", "Perpetual", 0, "0.5"),
            listing("OPT", "Option", expiry, "0.1"),
        ],
    ))
    .unwrap();
    for d in 0..100u64 {
        let t = d * day;
        s.apply(&release(
            "a",
            0,
            t + 1,
            vec![trade("PERP", t, 10, 1), trade("OPT", t, 5, 1)],
        ))
        .unwrap();
    }
    s.retain().unwrap();
    s.close().unwrap();
    // The pass's instant is kept across serves.
    let (s, _) = open(&p);
    let kept: String = s
        .connection()
        .query_row(
            "SELECT value FROM meta WHERE key = 'retention_at'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    // On event time: the last trade's, not its release's.
    assert_eq!(kept, (99 * day).to_string());
    s.close().unwrap();
    let r = Reader::new(&p);
    let now = 99 * day;
    let first = |sym: &str, tf: u64| {
        r.candles(sym, tf, 0, u64::MAX, 2_000)
            .unwrap()
            .bars
            .first()
            .map(|b| b.t)
    };
    // 1 s: 30 days for the perpetual, 3 for the option.
    assert_eq!(first("PERP", 1), Some(now - 30 * day));
    assert_eq!(first("OPT", 1), Some(now - 3 * day));
    // 1 m: the perpetual's for ever; the option's until expiry plus 90 days.
    assert_eq!(first("PERP", 60), Some(0));
    assert_eq!(
        first("OPT", 60),
        None,
        "expired 97 days before the store's end"
    );
    assert_eq!(first("OPT", 86_400), Some(0), "1 d kept for ever");
}

#[test]
fn a_full_channel_is_a_gap() {
    let p = path("overflow");
    let mut settings = Settings::at(p.clone());
    settings.queue = 1;
    settings.commit_ms = 60_000;
    let (tx, writer) = spawn(settings).unwrap();
    for n in 0..2_000u64 {
        tx.send(release("a", 0, n * NS, vec![trade("S", n * NS, 10, 1)]));
    }
    let status = Arc::clone(tx.status());
    drop(tx);
    writer.join();
    let dropped = status.dropped.load(Ordering::Relaxed);
    let written = status.written.load(Ordering::Relaxed);
    assert_eq!(dropped + written, 2_000);
    // Every drop is a gap, those after the last release written too (the
    // close places them).
    let gaps = Reader::new(&p).gaps(0, u64::MAX).unwrap();
    assert_eq!(gaps.iter().map(|g| g.releases).sum::<u64>(), dropped);

    // Deterministic: the gap is where the drops were, not where the
    // writer next looked.
    let q = path("overflow-store");
    let (mut s, status) = open(&q);
    s.apply(&release("a", 0, NS, vec![trade("S", NS, 10, 1)]))
        .unwrap();
    for t in [2, 3, 4] {
        status.drop_release(t * NS);
    }
    // A release queued before the drops: no gap yet.
    s.apply(&release("a", 0, NS + 1, vec![])).unwrap();
    s.apply(&release("a", 0, 5 * NS, vec![trade("S", 5 * NS, 10, 1)]))
        .unwrap();
    // Dropped after the last release written: placed at the close.
    status.drop_release(9 * NS);
    s.close().unwrap();
    let gaps = Reader::new(&q).gaps(0, u64::MAX).unwrap();
    let got: Vec<_> = gaps
        .iter()
        .map(|g| (g.from, g.to, g.reason.as_str(), g.releases))
        .collect();
    assert_eq!(
        got,
        [
            (NS + 1, 4 * NS, "overflow", 3),
            (5 * NS, 9 * NS, "overflow", 1)
        ]
    );
}

#[test]
fn a_symbol_listed_again_with_another_tick_loses_its_bars() {
    let p = path("relist");
    let (mut s, _) = open(&p);
    s.apply(&release(
        "a",
        0,
        1,
        vec![listing("S", "Spot", 0, "0.5"), trade("S", 0, 10, 1)],
    ))
    .unwrap();
    s.apply(&release("b", NS, NS, vec![listing("S", "Spot", 0, "0.5")]))
        .unwrap();
    s.commit().unwrap();
    let r = Reader::new(&p);
    assert_eq!(
        r.candles("S", 1, 0, u64::MAX, 10).unwrap().bars.len(),
        1,
        "same spec kept"
    );
    s.apply(&release(
        "c",
        2 * NS,
        2 * NS,
        vec![listing("S", "Spot", 0, "0.1")],
    ))
    .unwrap();
    s.close().unwrap();
    assert!(r.candles("S", 1, 0, u64::MAX, 10).unwrap().bars.is_empty());
    assert_eq!(r.instruments().unwrap()[0].listing.tick, "0.1");
}

#[test]
fn index_bars_and_the_page_limit() {
    let p = path("index");
    let (mut s, _) = open(&p);
    for n in 0..300u64 {
        let v = Decimal::from(1_000 + n % 11);
        s.apply(&release(
            "a",
            0,
            n * NS,
            vec![Event::Index {
                t: n * NS,
                value: v,
            }],
        ))
        .unwrap();
    }
    s.close().unwrap();
    let r = Reader::new(&p);
    let (minutes, older) = r.index(60, 0, u64::MAX, 2).unwrap();
    assert!(older);
    assert_eq!(
        minutes.iter().map(|b| b.t / NS).collect::<Vec<_>>(),
        [180, 240]
    );
    assert_eq!(minutes[1].open, Decimal::from(1_000 + 240 % 11));
    assert_eq!(minutes[1].high, Decimal::from(1_010));
    let (all, older) = r.index(60, 0, 120 * NS, 10).unwrap();
    assert!(!older);
    assert_eq!(all.len(), 2);
}

#[test]
fn a_partial_bar_is_the_stored_part_of_a_bucket() {
    let p = path("partial");
    let (mut s, _) = open(&p);
    let tr: Vec<(u64, u128, u64)> = (0..7_300u64)
        .step_by(7)
        .map(|n| (n * NS, 10 + u128::from(n % 3), 1))
        .collect();
    for (t, pr, q) in &tr {
        s.apply(&release("a", 0, *t + 1, vec![trade("S", *t, *pr, *q)]))
            .unwrap();
    }
    s.close().unwrap();
    let r = Reader::new(&p);
    // The hour 3600..7200 up to 7000.5 s: 1 h rows none whole, 1 m rows to
    // 6960, 1 s rows to 7000; the second that holds `to` is left out (it
    // may hold trades after `to`).
    let to = 7_000 * NS + NS / 2;
    let want: Vec<(u64, u128, u64)> = tr
        .iter()
        .copied()
        .filter(|(t, _, _)| *t >= 3_600 * NS && *t < 7_000 * NS)
        .collect();
    let mut b = expected(&want, 3_600)[0];
    b.t = 3_600 * NS;
    assert_eq!(r.partial("S", 3_600, 3_600 * NS, to).unwrap(), Some(b));
}

#[test]
fn a_file_that_does_not_read_is_set_aside() {
    let p = path("corrupt");
    std::fs::write(&p, vec![0x5a_u8; 8_192]).unwrap();
    let (mut s, _) = open(&p);
    s.apply(&release("a", 0, NS, vec![trade("S", NS, 10, 1)]))
        .unwrap();
    s.close().unwrap();
    assert_eq!(
        Reader::new(&p)
            .candles("S", 1, 0, u64::MAX, 10)
            .unwrap()
            .bars
            .len(),
        1
    );
    let aside = std::fs::read_dir(p.parent().unwrap())
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains(".corrupt-")
        })
        .count();
    assert_eq!(aside, 1);
}

fn settings(p: &Path) -> Settings {
    Settings {
        busy_ms: 100,
        ..Settings::at(p.to_path_buf())
    }
}

fn files(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

#[test]
fn a_damaged_file_goes_aside_with_its_wal_and_shm() {
    let p = path("aside-wal");
    let dir = p.parent().unwrap().to_owned();
    std::fs::write(&p, vec![0x5a_u8; 8_192]).unwrap();
    let side = |ext: &str| {
        let mut n = p.as_os_str().to_owned();
        n.push(ext);
        PathBuf::from(n)
    };
    std::fs::write(side("-wal"), b"wal bytes").unwrap();
    std::fs::write(side("-shm"), b"shm bytes").unwrap();
    let (s, _) = open(&p);
    s.close().unwrap();
    let names = files(&dir);
    let aside: Vec<&String> = names.iter().filter(|n| n.contains(".corrupt-")).collect();
    assert_eq!(aside.len(), 3, "{names:?}");
    let wal = aside.iter().find(|n| n.ends_with("-wal")).unwrap();
    assert_eq!(
        std::fs::read(dir.join(wal)).unwrap(),
        b"wal bytes",
        "kept, not deleted"
    );
}

#[test]
fn errors_that_are_not_damage_leave_the_file() {
    // Busy: another connection holds the file's lock.
    let p = path("busy");
    let (s, _) = open(&p);
    s.close().unwrap();
    let before = files(p.parent().unwrap());
    let other = rusqlite::Connection::open(&p).unwrap();
    other
        .execute_batch("PRAGMA locking_mode = EXCLUSIVE; BEGIN EXCLUSIVE;")
        .unwrap();
    let e = Store::open(settings(&p), Arc::new(Status::default()))
        .map(|_| ())
        .unwrap_err();
    assert!(!e.is_corruption(), "{e}");
    drop(other);
    assert_eq!(files(p.parent().unwrap()), before, "nothing moved");

    // A bad path.
    let bad = path("bad-path")
        .with_file_name("no-such-dir")
        .join("history.db");
    let e = Store::open(settings(&bad), Arc::new(Status::default()))
        .map(|_| ())
        .unwrap_err();
    assert!(!e.is_corruption(), "{e}");

    // Another schema version: refused, and the file not written.
    let v = path("version");
    {
        let c = rusqlite::Connection::open(&v).unwrap();
        c.execute_batch(
            "CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
             INSERT INTO meta VALUES ('version', '99');",
        )
        .unwrap();
    }
    let bytes = std::fs::read(&v).unwrap();
    let e = Store::open(settings(&v), Arc::new(Status::default()))
        .map(|_| ())
        .unwrap_err();
    assert!(
        matches!(e, xynthex_history::HistoryError::Schema { .. }),
        "{e}"
    );
    assert_eq!(std::fs::read(&v).unwrap(), bytes, "not changed");
    assert_eq!(
        files(v.parent().unwrap()),
        ["history.db"],
        "no WAL, nothing aside"
    );
}

#[test]
fn a_restart_writes_the_open_bars_first_and_clips_the_old_gaps() {
    let p = path("restart-flush");
    {
        let (mut s, _) = open(&p);
        s.apply(&release(
            "a",
            0,
            951 * NS,
            vec![trade("S", 950 * NS, 10, 2)],
        ))
        .unwrap();
        s.commit().unwrap();
        // Not closed: a crash gap from 951 s follows.
    }
    let (mut s, _) = open(&p);
    // Run a goes on (same run id), its 999 s bar open and not committed.
    s.apply(&release(
        "a",
        0,
        1_000 * NS,
        vec![trade("S", 999 * NS, 11, 1)],
    ))
    .unwrap();
    // Run b goes back to 980 s.
    s.apply(&release(
        "b",
        980 * NS,
        981 * NS,
        vec![trade("S", 980 * NS, 12, 1)],
    ))
    .unwrap();
    s.close().unwrap();
    let r = Reader::new(&p);
    let ones = r.candles("S", 1, 0, u64::MAX, 10).unwrap().bars;
    assert_eq!(
        ones.iter().map(|b| b.t / NS).collect::<Vec<_>>(),
        [950, 980],
        "run a's 950 s bar written, its 999 s bar gone with the overlap"
    );
    let minutes = r.candles("S", 60, 0, u64::MAX, 10).unwrap().bars;
    assert_eq!(minutes.iter().map(|b| b.volume).collect::<Vec<_>>(), [2, 1]);
    let gaps: Vec<_> = r
        .gaps(0, u64::MAX)
        .unwrap()
        .into_iter()
        .map(|g| (g.from / NS, g.to / NS, g.reason))
        .collect();
    assert_eq!(
        gaps,
        [
            (951, 980, "crash".to_owned()),
            (980, 980, "restart".to_owned())
        ],
        "the crash gap clipped at the restart, a point marker"
    );
}

#[test]
fn a_run_an_hour_before_the_end_loses_no_bar() {
    let p = path("hour-back");
    let (mut s, _) = open(&p);
    const SYMBOLS: u64 = 50;
    let end = 4 * 3_600;
    // Run a: every symbol trades every 10 s for 4 h.
    for sec in (0..end).step_by(10) {
        let events = (0..SYMBOLS)
            .map(|i| trade(&format!("S{i}"), sec * NS, 100 + u128::from(i), 1))
            .collect();
        s.apply(&release("a", 0, sec * NS + 1, events)).unwrap();
        if sec % 300 == 0 {
            s.commit().unwrap();
        }
    }
    s.commit().unwrap();
    let rows = |s: &Store| -> i64 {
        s.connection()
            .query_row("SELECT COUNT(*) FROM bars", [], |r| r.get(0))
            .unwrap()
    };
    let before = rows(&s);
    // Run b starts an hour before the store's end, mid minute.
    let start = (end - 3_600) * NS + 30 * NS + NS / 2;
    // The restart's work, independent of the host's speed: the rows it
    // writes (inserts, updates and deletes alike) are a few a symbol (the
    // straddling minute, hour and day folded into the new segment), not
    // the overlap's (an hour of 1 s bars, 360 a symbol). Its time is the
    // bench's (`retention_cost`, going back an hour at 647 symbols).
    let changes = s.connection().total_changes();
    s.apply(&release(
        "b",
        start,
        start + 1,
        vec![trade("S0", start, 7, 3)],
    ))
    .unwrap();
    s.commit().unwrap();
    let touched = s.connection().total_changes() - changes;
    let overlap = SYMBOLS * 360;
    assert!(
        touched <= 4 * SYMBOLS + 20,
        "the restart is one small fold a symbol: {touched} rows changed, the overlap holds {overlap}"
    );
    assert!(rows(&s) >= before, "no bar deleted");
    for sec in (start / NS + 1)..(start / NS + 120) {
        s.apply(&release(
            "b",
            start,
            sec * NS + 1,
            vec![trade("S0", sec * NS, 7, 1)],
        ))
        .unwrap();
    }
    s.commit().unwrap();
    let r = Reader::new(&p);
    // The lineage: run a before the start, run b from it, one bar a
    // bucket, ascending.
    let ones = r.candles("S0", 1, 0, u64::MAX, 2_000).unwrap().bars;
    let ts: Vec<u64> = ones.iter().map(|b| b.t).collect();
    assert!(ts.windows(2).all(|w| w[0] < w[1]), "one bar a second");
    assert!(ones.iter().all(|b| (b.t + NS <= start) == (b.open == 100)));
    let minute = bucket(start, 60);
    let m = r.candles("S0", 60, minute, minute + 1, 1).unwrap().bars;
    // 30 s of run a (3 trades, at :00, :10, :20; :30 is at the start's
    // second, cut), then run b's 3 + 29.
    assert_eq!((m[0].open, m[0].volume), (100, 3 + 3 + 29));
    let hours = r.candles("S0", 3_600, 0, u64::MAX, 10).unwrap().bars;
    assert_eq!(hours.len(), 4);
    // The last hour: run a's first 30 s of it, then run b; none of run
    // a's abandoned hour.
    assert_eq!(hours[3].volume, 3 + 3 + 119);
    // The abandoned hour is still there, in segment 0.
    let old = r.seeing(Sel::Segment(0));
    let all = old.candles("S0", 1, 0, u64::MAX, 2_000).unwrap().bars;
    assert_eq!(all.len(), usize::try_from(end / 10).unwrap());
    let other = r.candles("S1", 1, start, u64::MAX, 2_000).unwrap().bars;
    assert!(other.is_empty(), "S1 did not trade in run b's timeline");
    s.close().unwrap();
}

fn listed_at(symbol: &str, kind: &str, t: u64) -> Event {
    let Event::Listed(mut l) = listing(symbol, kind, 0, "0.5") else {
        unreachable!()
    };
    l.t = t;
    Event::Listed(l)
}

fn with(p: &Path, f: impl FnOnce(&mut Settings)) -> (Store, Arc<Status>) {
    let mut set = Settings::at(p.to_path_buf());
    f(&mut set);
    let status = Arc::new(Status::default());
    (Store::open(set, Arc::clone(&status)).expect("open"), status)
}

#[test]
fn chains_of_restarts_read_one_bar_a_bucket_at_every_level() {
    let p = path("chains");
    let (mut s, _) = open(&p);
    let (h, m) = (3_600 * NS, 60 * NS);
    let mut lineage: Vec<(u64, u128, u64)> = Vec::new();
    let mut index: Vec<(u64, u128)> = Vec::new();
    // (run, start, end, price): each start before the store's end.
    let runs = [
        ("a", 0, 3 * h, 10),
        // Back, mid hour and minute.
        ("b", 2 * h + 10 * m + 3 * NS, 2 * h + 40 * m, 20),
        // Further back than b: both earlier cuts move to it.
        ("c", h + 30 * m, 2 * h, 30),
        // Back inside c's timeline, after c's start, the same hour.
        ("d", h + 50 * m + 21 * NS, 2 * h + 20 * m, 40),
        // The same start again.
        ("e", h + 50 * m + 21 * NS, 2 * h + 10 * m, 50),
        // On an hour boundary: no fold.
        ("f", 2 * h, 2 * h + 30 * m, 60),
        // On a minute boundary.
        ("g", 2 * h + 5 * m, 2 * h + 15 * m, 70),
    ];
    for (name, start, end, price) in runs {
        lineage.retain(|(t, _, _)| *t < start);
        index.retain(|(t, _)| *t < start);
        let mut t = start;
        while t < end {
            s.apply(&release(
                name,
                start,
                t + 1,
                vec![
                    trade("S", t, price, 1),
                    Event::Index {
                        t,
                        value: Decimal::from(price),
                    },
                ],
            ))
            .unwrap();
            lineage.push((t, price, 1));
            index.push((t, price));
            t += 7 * NS;
        }
        s.commit().unwrap();
    }
    let r = Reader::new(&p);
    assert_eq!(r.segment().unwrap(), 6);
    for tf in [1, 60, 3_600, 86_400] {
        let got = r.candles("S", tf, 0, u64::MAX, 5_000).unwrap().bars;
        assert_eq!(got, expected(&lineage, tf), "the lineage at {tf} s");
        let (ix, _) = r.index(tf, 0, u64::MAX, 5_000).unwrap();
        let mut want: Vec<(u64, Decimal)> = Vec::new();
        for (t, v) in &index {
            let b = bucket(*t, tf);
            match want.last_mut() {
                Some(last) if last.0 == b => last.1 = Decimal::from(*v),
                _ => want.push((b, Decimal::from(*v))),
            }
        }
        let got: Vec<(u64, Decimal)> = ix.iter().map(|b| (b.t, b.close)).collect();
        assert_eq!(
            got, want,
            "index bars at {tf} s: one a bucket, the lineage's close"
        );
    }
    // Every abandoned timeline is still there whole, in its segment.
    let b = r
        .seeing(Sel::Segment(1))
        .candles("S", 1, 0, u64::MAX, 5_000)
        .unwrap()
        .bars;
    assert!(b.iter().all(|x| x.close == 20) && !b.is_empty());
    assert_eq!(b[0].t, 2 * h + 10 * m + 3 * NS);
    assert!(b.last().unwrap().t >= 2 * h + 39 * m && b.last().unwrap().t < 2 * h + 40 * m);
}

#[test]
fn retention_follows_the_timeline_after_a_run_goes_back() {
    let p = path("retention-back");
    let (h, m) = (3_600 * NS, 60 * NS);
    let (mut s, _) = with(&p, |set| set.retention.linear_1s = Some(2 * 3_600));
    s.apply(&release(
        "a",
        0,
        0,
        vec![listing("S", "Perpetual", 0, "0.5")],
    ))
    .unwrap();
    // Run a to 10 h: its last pass, at 9 h, ages its 1 s rows before 7 h.
    let mut t = 0;
    while t < 10 * h {
        s.apply(&release("a", 0, t + 1, vec![trade("S", t, 10, 1)]))
            .unwrap();
        s.commit().unwrap();
        t += m;
    }
    while s.retention_pending() {
        s.retain_step().unwrap();
    }
    // Back to 3 h: the next pass is an hour of the new timeline away, not
    // an hour past 9 h.
    let start = 3 * h;
    s.apply(&release(
        "b",
        start,
        start + 1,
        vec![trade("S", start, 20, 1)],
    ))
    .unwrap();
    s.commit().unwrap();
    let at = |s: &Store| -> String {
        s.connection()
            .query_row(
                "SELECT value FROM meta WHERE key = 'retention_at'",
                [],
                |r| r.get(0),
            )
            .unwrap()
    };
    assert_eq!(at(&s), start.to_string());
    let mut t = start + m;
    while t <= 6 * h + m {
        s.apply(&release("b", start, t + 1, vec![trade("S", t, 20, 1)]))
            .unwrap();
        s.commit().unwrap();
        t += m;
    }
    while s.retention_pending() {
        s.retain_step().unwrap();
    }
    // The pass at 6 h cut 4 h: run b's first hour is aged.
    let r = Reader::new(&p);
    let first = |sel: Sel| {
        r.seeing(sel)
            .candles("S", 1, 0, u64::MAX, 5_000)
            .unwrap()
            .bars[0]
            .t
    };
    assert_eq!(first(Sel::Lineage), 4 * h);
    assert_eq!(first(Sel::Segment(0)), 7 * h, "run a's rows from 7 h kept");
    s.close().unwrap();
}

#[test]
fn a_retention_pass_resumes_where_its_last_step_stopped() {
    let p = path("retention-cursor");
    let h = 3_600 * NS;
    // A step stops after one batch: each step finishes one symbol.
    let (mut s, _) = with(&p, |set| {
        set.retention.linear_1s = Some(3_600);
        set.retention_step_ms = 0;
    });
    let listed: Vec<Event> = (0..3_000)
        .map(|i| listing(&format!("P{i:04}"), "Perpetual", 0, "0.5"))
        .collect();
    s.apply(&release("a", 0, 0, listed)).unwrap();
    let mut t = 0;
    while t < 3 * h {
        let trades = (0..20)
            .map(|i| trade(&format!("P{:04}", i * 150), t, 10, 1))
            .collect();
        s.apply(&release("a", 0, t + 1, trades)).unwrap();
        t += 60 * NS;
    }
    s.retain().unwrap();
    let mut steps = 1;
    while s.retention_pending() {
        s.retain_step().unwrap();
        steps += 1;
        assert!(steps < 10_000, "the walk ends");
    }
    assert!(
        steps >= 3_000,
        "one symbol a step, never from the start: {steps}"
    );
    let r = Reader::new(&p);
    for i in 0..20 {
        let bars = r
            .candles(&format!("P{:04}", i * 150), 1, 0, u64::MAX, 5_000)
            .unwrap()
            .bars;
        assert_eq!(bars[0].t, 3 * h - 60 * NS - h, "P{:04} aged", i * 150);
    }
    s.close().unwrap();
}

#[test]
fn a_store_of_the_first_schema_is_refused_untouched() {
    let p = path("schema-1");
    {
        let c = rusqlite::Connection::open(&p).unwrap();
        c.execute_batch(
            "CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
             INSERT INTO meta VALUES ('version', '1');
             CREATE TABLE bars(symbol TEXT NOT NULL, tf INTEGER NOT NULL,
               t INTEGER NOT NULL, PRIMARY KEY (symbol, tf, t)) WITHOUT ROWID;",
        )
        .unwrap();
    }
    let before = std::fs::read(&p).unwrap();
    let err = Store::open(Settings::at(p.clone()), Arc::new(Status::default()))
        .err()
        .expect("refused");
    assert!(
        err.to_string()
            .contains("schema version 1, this build reads 2"),
        "{err}"
    );
    assert_eq!(std::fs::read(&p).unwrap(), before, "not written");
}

#[test]
fn a_fold_over_aged_rows_records_a_gap() {
    let p = path("fold-aged");
    let (h, m) = (3_600 * NS, 60 * NS);
    let (mut s, _) = with(&p, |set| set.retention.linear_1s = Some(3_600));
    s.apply(&release(
        "a",
        0,
        0,
        vec![listing("S", "Perpetual", 0, "0.5")],
    ))
    .unwrap();
    let mut t = 0;
    while t < 10 * h {
        s.apply(&release("a", 0, t + 1, vec![trade("S", t, 10, 1)]))
            .unwrap();
        s.commit().unwrap();
        t += 15 * NS;
    }
    while s.retention_pending() {
        s.retain_step().unwrap();
    }
    // Back to 5 h 30 m 15 s: its minute's 1 s rows were aged at 9 h.
    let start = 5 * h + 30 * m + 15 * NS;
    s.apply(&release(
        "b",
        start,
        start + 1,
        vec![trade("S", start, 20, 1)],
    ))
    .unwrap();
    s.close().unwrap();
    let gaps: Vec<(u64, u64, String)> = Reader::new(&p)
        .gaps(0, u64::MAX)
        .unwrap()
        .into_iter()
        .map(|g| (g.from, g.to, g.reason))
        .collect();
    assert!(
        gaps.contains(&(5 * h + 30 * m, start, "retained".to_owned())),
        "{gaps:?}"
    );
    assert!(gaps.contains(&(start, start, "restart".to_owned())));
}

#[test]
fn instruments_follow_the_lineage() {
    let p = path("instruments-lineage");
    let (mut s, _) = open(&p);
    // Run a: X and Y listed at 100 s, Y halted at 300 s.
    s.apply(&release(
        "a",
        0,
        100 * NS,
        vec![
            listed_at("X", "Perpetual", 100 * NS),
            listed_at("Y", "Perpetual", 100 * NS),
        ],
    ))
    .unwrap();
    s.apply(&release(
        "a",
        0,
        400 * NS,
        vec![Event::Status {
            symbol: "Y".into(),
            status: "Halted".into(),
            t: 300 * NS,
        }],
    ))
    .unwrap();
    // Run b goes back to 250 s and lists X again.
    s.apply(&release(
        "b",
        250 * NS,
        260 * NS,
        vec![listed_at("X", "Perpetual", 250 * NS)],
    ))
    .unwrap();
    // Run c goes back to 150 s and lists nothing.
    s.apply(&release("c", 150 * NS, 160 * NS, vec![])).unwrap();
    s.close().unwrap();
    let rows = Reader::new(&p).instruments().unwrap();
    let get = |sym: &str| rows.iter().find(|r| r.listing.symbol == sym).cloned();
    let x = get("X").expect("X: listed at 100 s, before every cut");
    assert_eq!(x.listing.t, 100 * NS);
    let y = get("Y").expect("Y");
    assert_eq!(
        (y.status.as_str(), y.status_t),
        ("Active", 100 * NS),
        "the halt at 300 s is an abandoned timeline's"
    );
}

#[test]
fn a_resubscribe_is_a_gap_and_a_continued_run_no_segment() {
    let p = path("resubscribe");
    let (mut s, _) = open(&p);
    s.apply(&release("a", 0, 10 * NS, vec![trade("S", 9 * NS, 1, 1)]))
        .unwrap();
    s.apply(&release(
        "a",
        0,
        20 * NS,
        vec![Event::Lost {
            from: 10 * NS,
            to: 20 * NS,
        }],
    ))
    .unwrap();
    // A run that starts at the store's end continues it.
    s.apply(&release(
        "b",
        20 * NS,
        21 * NS,
        vec![trade("S", 20 * NS, 2, 1)],
    ))
    .unwrap();
    s.close().unwrap();
    let r = Reader::new(&p);
    assert_eq!(r.segment().unwrap(), 0);
    let gaps: Vec<(u64, u64, String)> = r
        .gaps(0, u64::MAX)
        .unwrap()
        .into_iter()
        .map(|g| (g.from / NS, g.to / NS, g.reason))
        .collect();
    assert_eq!(gaps, [(10, 20, "resubscribe".to_owned())]);
}
