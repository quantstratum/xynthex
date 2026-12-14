//! The writer's cost (`docs/design/history-store.md` section 3.3), run by
//! hand: `cargo test -p xynthex-history --release --test bench --
//! --ignored --nocapture`. Prints, per load, the writer's CPU per
//! simulated second, the bytes on disk per simulated hour, and how many
//! times real time the writer keeps up (the channel's margin at k = 1).
//! `retention_cost` fills a steady state store (647 symbols, 30 days of
//! 1 s bars, about 70 GB: `XH_BENCH_DAYS` and `XH_BENCH_SYMBOLS` shrink
//! it; `XH_BENCH_DIR` places it) and times the hourly retention pass.

#![allow(clippy::cast_precision_loss)]

use rust_decimal::Decimal;
use std::sync::Arc;
use std::time::Instant;
use xynthex_history::{Event, NS, Release, Settings, Status, Store};

/// Releases per simulated second: the feeds' 100 ms latency.
const RELEASES_PER_S: u64 = 10;
/// A commit per 250 ms of wall time at k = 1: every 2.5 releases.
const COMMIT_EVERY: u64 = 3;

/// `symbols` each trading `per_s` times a second, for `hours`.
fn load(name: &str, symbols: usize, per_s: u64, hours: u64) {
    let dir = std::env::temp_dir().join(format!("xynthex-history-bench-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{name}.db"));
    let mut s = Store::open(Settings::at(path.clone()), Arc::new(Status::default())).unwrap();
    let names: Vec<String> = (0..symbols).map(|i| format!("S{i}")).collect();
    let seconds = hours * 3_600;
    let step = NS / RELEASES_PER_S;
    let began = Instant::now();
    let mut releases = 0u64;
    let mut price = 10_000u128;
    for sec in 0..seconds {
        for r in 0..RELEASES_PER_S {
            let t0 = sec * NS + r * step;
            let mut events = Vec::new();
            // `per_s` trades a second, spread over the releases.
            for (i, sym) in names.iter().enumerate() {
                let n = per_s * (r + 1) / RELEASES_PER_S - per_s * r / RELEASES_PER_S;
                for k in 0..n {
                    price = 10_000 + (price + 7 * u128::from(k) + i as u128) % 97;
                    events.push(Event::Trade {
                        symbol: sym.clone(),
                        t: t0 + k,
                        price,
                        qty: 1 + k,
                    });
                }
            }
            if r == 0 {
                events.push(Event::Index {
                    t: t0,
                    value: Decimal::from(1_000 + sec % 13),
                });
            }
            s.apply(&Release {
                run_id: "bench".into(),
                run_start: 0,
                release_t: t0 + step - 1,
                events,
            })
            .unwrap();
            releases += 1;
            if releases.is_multiple_of(COMMIT_EVERY) {
                s.commit().unwrap();
            }
        }
    }
    s.close().unwrap();
    let wall = began.elapsed().as_secs_f64();
    let bytes: u64 = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().metadata().unwrap().len())
        .sum();
    #[allow(clippy::cast_precision_loss)]
    let (secs, hrs) = (seconds as f64, hours as f64);
    #[allow(clippy::cast_precision_loss)]
    let per_hour = bytes as f64 / hrs;
    println!(
        "{name}: {symbols} symbols x {per_s}/s, {hours} h: {:.1} us CPU per sim s \
         ({:.3} % of a core at k = 1), {:.1} MB per sim h, keeps up at {:.0}x real time",
        wall / secs * 1e6,
        wall / secs * 100.0,
        per_hour / 1e6,
        secs / wall,
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[ignore = "a bench: run by hand"]
fn write_cost() {
    load("liquid", 1, 4, 6);
    load("b4", 40, 1, 2);
    load("worst", 647, 1, 1);
}

/// A store at the retention's steady state: `symbols` perpetuals with a
/// 1 s bar every second and a 1 m bar every minute for `days` days and
/// one hour, so a pass deletes one hour of 1 s bars of every symbol.
fn fill(path: &std::path::Path, symbols: usize, days: u64) -> u64 {
    {
        let s = Store::open(Settings::at(path.to_owned()), Arc::new(Status::default())).unwrap();
        s.close().unwrap();
    }
    let c = rusqlite::Connection::open(path).unwrap();
    c.execute_batch("PRAGMA journal_mode = OFF; PRAGMA synchronous = OFF;")
        .unwrap();
    let end = (days * 86_400 + 3_600) * NS;
    let mut names: Vec<String> = (0..symbols).map(|i| format!("S{i:04}")).collect();
    names.sort();
    for (n, sym) in names.iter().enumerate() {
        c.execute_batch("BEGIN").unwrap();
        c.execute(
            "INSERT INTO instruments(symbol, kind, underlying, quote, expiry, strike, put_call,
               tick, lot, contract_size, settlement, min_qty, max_qty, fee_schedule,
               listing_time, settlement_window, listed_t, status, status_t, last_id)
             VALUES (?1, 'Perpetual', 'XYZ', 'USDC', 0, NULL, 'None', '0.5', '0.01', '1',
               'USDC', 1, 1000, 0, 0, NULL, 0, 'Active', 0, 1)",
            [sym],
        )
        .unwrap();
        for (tf, every) in [(1_i64, NS), (60, 60 * NS)] {
            c.execute(
                "WITH RECURSIVE s(t) AS (SELECT 0 UNION ALL SELECT t + ?3 FROM s WHERE t + ?3 < ?4)
                 INSERT INTO bars(symbol, tf, t, open, high, low, close, volume, pq, trades)
                 SELECT ?1, ?2, t, 10000, 10010, 9990, 10005, 4, '40020', 4 FROM s",
                rusqlite::params![
                    sym,
                    tf,
                    i64::try_from(every).unwrap(),
                    i64::try_from(end).unwrap()
                ],
            )
            .unwrap();
        }
        c.execute_batch("COMMIT").unwrap();
        if n % 50 == 0 {
            println!("fill: {n} of {symbols} symbols");
        }
    }
    c.execute(
        "INSERT OR REPLACE INTO meta(key, value)
         VALUES ('last_t', ?1), ('retention_at', ?1), ('clean', '1')",
        [end.to_string()],
    )
    .unwrap();
    c.execute_batch("PRAGMA journal_mode = WAL;").unwrap();
    end
}

#[test]
#[ignore = "a bench: run by hand"]
fn retention_cost() {
    let var = |k: &str, d: u64| {
        std::env::var(k)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(d)
    };
    let days = var("XH_BENCH_DAYS", 30);
    let symbols = usize::try_from(var("XH_BENCH_SYMBOLS", 647)).unwrap();
    let dir = std::env::var("XH_BENCH_DIR").map_or_else(
        |_| std::env::temp_dir().join(format!("xynthex-history-ret-{}", std::process::id())),
        std::path::PathBuf::from,
    );
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("steady.db");
    let began = Instant::now();
    let end = fill(&path, symbols, days);
    let bytes: u64 = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().metadata().unwrap().len())
        .sum();
    println!(
        "retention: filled {symbols} symbols x {days} d + 1 h ({:.1} GB) in {:.0} s",
        bytes as f64 / 1e9,
        began.elapsed().as_secs_f64()
    );
    // A run that continues the store: it starts at the store's end, so
    // nothing reads as time going back.
    let mut sec = end / NS + 1;
    let run_start = sec * NS;
    let one = |sec: u64| {
        let t0 = sec * NS;
        Release {
            run_id: "bench".into(),
            run_start,
            release_t: t0 + NS - 1,
            events: (0..symbols)
                .map(|i| Event::Trade {
                    symbol: format!("S{i:04}"),
                    t: t0,
                    price: 10_000,
                    qty: 1,
                })
                .collect(),
        }
    };
    // A serve that starts on the cold file: the view hands each release
    // to the writer with a `try_send` and never waits; the writer reads
    // every symbol's open bars on its first release. At 10 releases a
    // second for 20 s: the engine side's longest hand over, the queue's
    // longest backlog, and nothing dropped.
    {
        let (tx, writer) = xynthex_history::spawn(Settings::at(path.clone())).unwrap();
        let status = Arc::clone(tx.status());
        let began = Instant::now();
        let (mut hand, mut backlog, mut lag) = (0.0_f64, 0_u64, 0.0_f64);
        let mut sent = 0_u64;
        let mut behind_since: Option<Instant> = None;
        for k in 0..200_u64 {
            let due = began + std::time::Duration::from_millis(k * 100);
            while Instant::now() < due {
                let written = status.written.load(std::sync::atomic::Ordering::Relaxed);
                backlog = backlog.max(sent - written);
                if written + 1 >= sent {
                    behind_since = None;
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            let r = one(sec);
            sec += 1;
            let t = Instant::now();
            tx.send(r);
            hand = hand.max(t.elapsed().as_secs_f64());
            sent += 1;
            let written = status.written.load(std::sync::atomic::Ordering::Relaxed);
            if written + 1 < sent {
                let since = *behind_since.get_or_insert(t);
                lag = lag.max(since.elapsed().as_secs_f64());
            }
        }
        while status.written.load(std::sync::atomic::Ordering::Relaxed) < sent
            && began.elapsed().as_secs() < 120
        {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let dropped = status.dropped.load(std::sync::atomic::Ordering::Relaxed);
        println!(
            "cold open at {symbols} symbols: the engine side's longest hand over {:.3} ms, the \
             writer at most {backlog} releases ({lag:.2} s) behind, {dropped} dropped, state {}",
            hand * 1e3,
            status.state()
        );
        assert_eq!(dropped, 0, "the queue absorbs the cold open");
        assert!(hand < 0.001, "the engine side never waits on the writer");
        drop(tx);
        writer.close();
    }
    let mut s = Store::open(Settings::at(path.clone()), Arc::new(Status::default())).unwrap();
    let count = |s: &Store| -> i64 {
        s.connection()
            .query_row(
                "SELECT COUNT(*) FROM bars WHERE symbol = 'S0000' AND tf = 1 AND t <= ?1",
                [i64::try_from(end).unwrap()],
                |r| r.get(0),
            )
            .unwrap()
    };
    let before = count(&s);
    let pass = Instant::now();
    let mut steps = vec![];
    // Retention runs on the writer's thread after a commit: a release
    // that arrives meanwhile waits for the step. Between steps the bench
    // writes a release of a trade of every symbol and commits it (which
    // runs a step too, as live), so the longest wait is the longest
    // release with its step.
    let mut waits = vec![];
    let mut write_s = 0.0;
    let mut release = |s: &mut Store| {
        s.apply(&one(sec)).unwrap();
        sec += 1;
        s.commit().unwrap();
    };
    // A live writer has its open bars in memory: one release first, not
    // timed, loads them (a cold read of every symbol's open buckets).
    let w = Instant::now();
    release(&mut s);
    println!(
        "retention: the first release after the open (cold open bars): {:.0} ms",
        w.elapsed().as_secs_f64() * 1e3
    );
    let t = Instant::now();
    s.retain().unwrap();
    steps.push(t.elapsed().as_secs_f64());
    // A pending pass goes on after each commit, as live: a release's
    // wait is its write and commit plus the step after it.
    while s.retention_pending() {
        let w = Instant::now();
        release(&mut s);
        waits.push(w.elapsed().as_secs_f64());
        let t = Instant::now();
        s.retain_step().unwrap();
        steps.push(t.elapsed().as_secs_f64());
        write_s += w.elapsed().as_secs_f64() - t.elapsed().as_secs_f64();
    }
    for (i, w) in waits.iter().enumerate().filter(|(_, w)| **w > 0.2) {
        println!(
            "retention: release {i} (sim s {}) took {:.0} ms",
            i + 2,
            w * 1e3
        );
    }
    let total = pass.elapsed().as_secs_f64() - write_s;
    let deleted = before - count(&s);
    let max = steps.iter().copied().fold(0.0_f64, f64::max);
    let wait = waits.iter().copied().fold(0.0_f64, f64::max).max(max);
    println!(
        "retention: one pass (one sim hour and more of 1 s bars of {symbols} symbols, {deleted} \
         rows a symbol): {:.2} s in {} steps (longest {:.0} ms), the writer waited at most {:.0} ms, \
         {:.3} % of a core at k = 1",
        total,
        steps.len(),
        max * 1e3,
        wait * 1e3,
        total / 3_600.0 * 100.0
    );
    // The hour past the 30 days and the seconds written since the fill.
    assert!(deleted >= 3_600, "an hour of 1 s bars a symbol at least");
    assert!(max < 0.5, "a retention step holds the writer under 0.5 s");
    // The engine never waits on the writer (it hands over with
    // `try_send`); the writer's wait only bounds its backlog in the
    // queue of 65,536 releases.
    assert!(wait < 2.0, "the writer waits under 2 s");
    // Time going back an hour at this size: a new segment, no delete.
    let rows = |s: &Store| -> i64 {
        s.connection()
            .query_row(
                "SELECT COUNT(*) FROM bars WHERE symbol = 'S0000'",
                [],
                |r| r.get(0),
            )
            .unwrap()
    };
    let kept = rows(&s);
    let back = (sec - 3_600) * NS + NS / 2;
    let t = Instant::now();
    s.apply(&Release {
        run_id: "back".into(),
        run_start: back,
        release_t: back + 1,
        events: vec![Event::Trade {
            symbol: "S0000".into(),
            t: back,
            price: 10_000,
            qty: 1,
        }],
    })
    .unwrap();
    s.commit().unwrap();
    let went_back = t.elapsed().as_secs_f64();
    println!(
        "going back 1 h at {symbols} symbols: {:.0} ms, {} rows of S0000 kept of {kept}",
        went_back * 1e3,
        rows(&s) - 1
    );
    assert!(rows(&s) > kept, "nothing deleted");
    assert!(
        went_back < 0.5,
        "a new segment holds the writer under 0.5 s"
    );
    s.close().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
