//! The accounts' fills, cash rows and runs (ADR 0026 addendum: fills
//! history): what the writer stores, what the reads page, the retention
//! per account, and a reopen of a store of the version before the tables.

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use xynthex_history::{AccountItem, CashRow, FillRow, Reader, Settings, spawn};

fn path(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "xynthex-history-accounts-{}-{name}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    dir.join("history.db")
}

fn fill(account: u32, seq: u64, acct_seq: u64, kind: &str) -> FillRow {
    FillRow {
        account,
        seq,
        index: 2,
        acct_seq,
        t: 1_000 + seq,
        kind: kind.into(),
        symbol: "XYZ-PERP".into(),
        side: "buy".into(),
        liquidity: (kind == "fill").then(|| "taker".to_owned()),
        price: (kind == "fill").then_some(101_250),
        qty: 2,
        fee: 1_234,
        realised: -16_276,
        report: format!(r#"{{"type":"{kind}","acctSeq":"{acct_seq}"}}"#),
    }
}

fn cash(account: u32, seq: u64, kind: &str) -> CashRow {
    CashRow {
        account,
        seq,
        index: 0,
        kind: kind.into(),
        symbol: "XYZ-PERP".into(),
        position_side: None,
        t: 2_000 + seq,
        lots: 2,
        price: (kind != "funding").then(|| "1012.5".to_owned()),
        amount: -56,
    }
}

fn rows(run: &str, fills: Vec<FillRow>, cash: Vec<CashRow>) -> AccountItem {
    AccountItem::Rows {
        run_id: run.into(),
        fills,
        cash,
    }
}

fn started(run: &str, wall: u64, t: u64) -> AccountItem {
    AccountItem::RunStarted {
        run_id: run.into(),
        wall_ns: wall,
        start_t: t,
    }
}

fn ended(run: &str, wall: u64, t: u64) -> AccountItem {
    AccountItem::RunEnded {
        run_id: run.into(),
        wall_ns: wall,
        end_t: t,
        status: "ended".into(),
        latest: Vec::new(),
    }
}

/// Writes `items` into a new store at `db` with `settings` changed by
/// `tune`, then closes it.
fn write(db: &std::path::Path, tune: impl FnOnce(&mut Settings), items: Vec<AccountItem>) {
    let mut settings = Settings::at(db.to_owned());
    tune(&mut settings);
    let (sender, writer) = spawn(settings).expect("open");
    for i in items {
        sender.send_account(i);
    }
    assert_eq!(sender.status().account_dropped.load(Ordering::Relaxed), 0);
    drop(sender);
    writer.join();
}

#[test]
fn fills_of_a_run_page_by_acct_seq() {
    let db = path("page");
    let mut fills: Vec<FillRow> = (1..=5).map(|i| fill(7, i, i * 3, "fill")).collect();
    fills.push(fill(7, 6, 18, "adlClose"));
    write(
        &db,
        |_| {},
        vec![
            started("r1", 10, 100),
            rows("r1", fills, vec![cash(7, 9, "funding")]),
            // Another account and another run: neither is read below.
            rows("r1", vec![fill(8, 1, 1, "fill")], Vec::new()),
            rows("r2", vec![fill(7, 1, 1, "fill")], Vec::new()),
        ],
    );
    let r = Reader::new(&db);
    // A full page: `through` is its last row; the next page goes on.
    let p = r.fills(7, "r1", 1, 2, false).expect("read");
    assert_eq!(
        p.rows.iter().map(|f| f.acct_seq).collect::<Vec<_>>(),
        [3, 6]
    );
    assert_eq!((p.through, p.latest, p.oldest), (6, 18, None));
    let p = r.fills(7, "r1", p.through + 1, 1_000, false).expect("read");
    assert_eq!(
        p.rows.iter().map(|f| f.acct_seq).collect::<Vec<_>>(),
        [9, 12, 15]
    );
    // The last page reads through `latest`, the ADL close left out.
    assert_eq!(p.through, 18);
    // With `adl`, the close is in its place.
    let p = r.fills(7, "r1", 13, 1_000, true).expect("read");
    assert_eq!(
        p.rows.iter().map(|f| f.kind.as_str()).collect::<Vec<_>>(),
        ["fill", "adlClose"]
    );
    // Every field reads back as written.
    let one = &r.fills(7, "r1", 3, 1, false).expect("read").rows[0];
    assert_eq!(one, &fill(7, 1, 3, "fill"));
    // Past the last fill: nothing, `through` stays at `from - 1`.
    let p = r.fills(7, "r1", 40, 10, false).expect("read");
    assert!(p.rows.is_empty());
    assert_eq!((p.through, p.latest), (39, 18));
    assert_eq!(r.cash(7, "r1").expect("read"), [cash(7, 9, "funding")]);
    assert!(r.cash(8, "r1").expect("read").is_empty());
}

/// QA 50: the run's end writes each account's last report store position,
/// so an earlier run's `latest` is the run's own (a last report that is
/// not a fill included), not its last stored fill's.
#[test]
fn the_run_end_sets_latest_past_the_last_fill() {
    let db = path("latest");
    write(
        &db,
        |_| {},
        vec![
            started("r1", 10, 100),
            rows(
                "r1",
                vec![fill(7, 1, 4, "fill"), fill(7, 2, 9, "fill")],
                Vec::new(),
            ),
            AccountItem::RunEnded {
                run_id: "r1".into(),
                wall_ns: 20,
                end_t: 200,
                status: "ended".into(),
                // Account 7's last report (10) is not a fill; account 8
                // has reports and no fill; an end below a stored fill
                // never lowers it.
                latest: vec![(7, 10), (8, 3)],
            },
            started("r2", 30, 300),
            rows("r2", vec![fill(9, 1, 5, "fill")], Vec::new()),
            AccountItem::RunEnded {
                run_id: "r2".into(),
                wall_ns: 40,
                end_t: 400,
                status: "ended".into(),
                latest: vec![(9, 2)],
            },
        ],
    );
    let r = Reader::new(&db);
    let p = r.fills(7, "r1", 1, 1_000, false).expect("read");
    assert_eq!(
        p.rows.iter().map(|f| f.acct_seq).collect::<Vec<_>>(),
        [4, 9]
    );
    assert_eq!((p.through, p.latest), (10, 10));
    // A client that saved `through` 10 asks from 11: empty, `latest` 10.
    let p = r.fills(7, "r1", 11, 1_000, false).expect("read");
    assert!(p.rows.is_empty());
    assert_eq!((p.through, p.latest), (10, 10));
    // A full page still ends at its last row.
    let p = r.fills(7, "r1", 1, 1, false).expect("read");
    assert_eq!((p.through, p.latest), (4, 10));
    let p = r.fills(8, "r1", 1, 1_000, false).expect("read");
    assert!(p.rows.is_empty());
    assert_eq!((p.through, p.latest), (3, 3));
    assert_eq!(r.fills(9, "r2", 1, 1_000, false).expect("read").latest, 5);
}

#[test]
fn runs_list_newest_first_and_end() {
    let db = path("runs");
    write(
        &db,
        |_| {},
        vec![
            started("r1", 10, 100),
            ended("r1", 20, 200),
            // r2 never ends: the next start marks it interrupted.
            started("r2", 30, 200),
            started("r3", 40, 300),
        ],
    );
    let r = Reader::new(&db);
    let (runs, more) = r.runs(None, 2).expect("read");
    assert!(more);
    assert_eq!(
        runs.iter()
            .map(|x| (x.run_id.as_str(), x.status.as_str()))
            .collect::<Vec<_>>(),
        [("r3", "running"), ("r2", "interrupted")]
    );
    // A `before` past any stored number is the newest page (QA P39).
    for before in [i64::MAX.unsigned_abs(), 1 << 63, u64::MAX] {
        assert_eq!(
            r.runs(Some(before), 2).expect("read"),
            (runs.clone(), true),
            "{before}"
        );
    }
    let (older, more) = r.runs(Some(runs[1].n), 2).expect("read");
    assert!(!more);
    assert_eq!(older.len(), 1);
    let r1 = &older[0];
    assert_eq!((r1.run_id.as_str(), r1.status.as_str()), ("r1", "ended"));
    assert_eq!(
        (r1.start_wall, r1.end_wall, r1.start_t, r1.end_t),
        (10, Some(20), 100, Some(200))
    );
    assert_eq!(r.run("r2").expect("read").map(|x| x.end_t), Some(None));
    assert!(r.run("nope").expect("read").is_none());
    // A run is known with no rows of the account; an unknown one is not.
    assert!(r.knows_run(7, "r1").expect("read"));
    assert!(!r.knows_run(7, "nope").expect("read"));
    let p = r.fills(7, "r1", 1, 10, false).expect("read");
    assert!(p.rows.is_empty());
    assert_eq!((p.through, p.latest), (0, 0));
}

#[test]
fn retention_keeps_the_newest_rows_per_account() {
    let db = path("retention");
    let cap = 4;
    let mut items = vec![started("r1", 1, 1)];
    // Ten fills of account 7 over two runs, one per release, and ten of
    // account 8: 7's oldest go, 8 keeps its own newest four.
    for i in 1..=6 {
        items.push(rows(
            "r1",
            vec![fill(7, i, i, "fill")],
            vec![cash(7, i, "funding")],
        ));
    }
    for i in 1..=4 {
        items.push(rows("r2", vec![fill(7, i, i, "fill")], Vec::new()));
    }
    for i in 1..=10 {
        items.push(rows("r1", vec![fill(8, i, i, "fill")], Vec::new()));
    }
    write(
        &db,
        |s| {
            s.retention.account_rows = Some(cap);
            // A commit per item: every one is checked.
            s.commit_releases = 1;
        },
        items,
    );
    let r = Reader::new(&db);
    // Run r1 of account 7 lost every fill: the read says from where.
    let p = r.fills(7, "r1", 1, 100, false).expect("read");
    assert!(p.rows.is_empty(), "{p:?}");
    assert_eq!((p.oldest, p.latest), (Some(7), 6));
    // r2 kept its four.
    let p = r.fills(7, "r2", 1, 100, false).expect("read");
    assert_eq!(p.rows.len(), 4);
    assert_eq!(p.oldest, None);
    // Account 8: its newest four, from 7; a page from 1 says so.
    let p = r.fills(8, "r1", 1, 100, false).expect("read");
    assert_eq!(
        p.rows.iter().map(|f| f.acct_seq).collect::<Vec<_>>(),
        [7, 8, 9, 10]
    );
    assert_eq!(p.oldest, Some(7));
    // A page past the cut has no `oldest`.
    assert_eq!(r.fills(8, "r1", 8, 100, false).expect("read").oldest, None);
    // Cash rows are capped apart.
    assert_eq!(
        r.cash(7, "r1")
            .expect("read")
            .iter()
            .map(|c| c.seq)
            .collect::<Vec<_>>(),
        [3, 4, 5, 6]
    );
}

#[test]
fn no_cap_keeps_every_row_and_a_reopen_keeps_them() {
    let db = path("keep");
    write(
        &db,
        |s| s.retention.account_rows = None,
        (1..=50)
            .map(|i| rows("r1", vec![fill(7, i, i, "fill")], Vec::new()))
            .collect(),
    );
    // A second serve on the same file adds its run's rows.
    write(
        &db,
        |_| {},
        vec![rows("r2", vec![fill(7, 1, 1, "fill")], Vec::new())],
    );
    let r = Reader::new(&db);
    assert_eq!(
        r.fills(7, "r1", 1, 1_000, false).expect("read").rows.len(),
        50
    );
    assert_eq!(
        r.fills(7, "r2", 1, 1_000, false).expect("read").rows.len(),
        1
    );
    // A row written twice (the same output) is kept once.
    write(
        &db,
        |_| {},
        vec![rows("r2", vec![fill(7, 1, 1, "fill")], Vec::new())],
    );
    assert_eq!(
        r.fills(7, "r2", 1, 1_000, false).expect("read").rows.len(),
        1
    );
}

#[test]
fn a_store_without_the_account_tables_gets_them() {
    let db = path("older");
    // A file of the same schema version written before the tables.
    {
        let conn = rusqlite::Connection::open(&db).expect("open");
        conn.execute_batch(
            "CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
             INSERT INTO meta VALUES ('version', '2'), ('clean', '1');",
        )
        .expect("schema");
    }
    write(&db, |_| {}, vec![started("r1", 1, 1)]);
    let r = Reader::new(&db);
    assert_eq!(r.runs(None, 10).expect("read").0.len(), 1);
}

/// ADR 0028: the expiry of a hedged account has a row per leg, which differ
/// in nothing but the leg and its amounts; both are kept, also in a file
/// written before the column, whose rows stay as they were.
#[test]
fn a_settlement_row_a_leg_also_in_an_older_file() {
    let db = path("legs");
    write(
        &db,
        |_| {},
        vec![
            started("r1", 10, 100),
            rows("r1", Vec::new(), vec![cash(7, 9, "funding")]),
        ],
    );
    // The table as it was before the column.
    let conn = rusqlite::Connection::open(&db).expect("open");
    conn.execute_batch(
        "ALTER TABLE cash RENAME TO new_cash;
         CREATE TABLE cash(
           account INTEGER NOT NULL, run_id TEXT NOT NULL,
           seq INTEGER NOT NULL, idx INTEGER NOT NULL,
           kind TEXT NOT NULL, symbol TEXT NOT NULL,
           t INTEGER NOT NULL, lots INTEGER NOT NULL, price TEXT, amount TEXT NOT NULL,
           UNIQUE(account, run_id, seq, idx, kind, symbol));
         INSERT INTO cash SELECT account, run_id, seq, idx, kind, symbol, t, lots, price, amount
           FROM new_cash;
         DROP TABLE new_cash;",
    )
    .expect("the old table");
    drop(conn);
    let leg = |side: &str, lots, amount| CashRow {
        position_side: Some(side.into()),
        lots,
        amount,
        ..cash(7, 12, "settlement")
    };
    let legs = [leg("long", 2, 40), leg("short", -1, -10)];
    write(
        &db,
        |_| {},
        vec![
            rows("r1", Vec::new(), legs.to_vec()),
            // Sent again, neither is stored twice.
            rows("r1", Vec::new(), legs.to_vec()),
        ],
    );
    let [long, short] = legs;
    assert_eq!(
        Reader::new(&db).cash(7, "r1").expect("read"),
        [cash(7, 9, "funding"), long, short]
    );
}
