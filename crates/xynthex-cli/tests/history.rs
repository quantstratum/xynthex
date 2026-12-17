//! XM9-M1b: the persistent history store under `serve`
//! (`docs/design/history-store.md` section 10). Two runs, the second
//! continuing the first, write one store with no gap; a third that goes
//! back in time replaces the overlap and records a restart gap; a rebuild
//! from the run directories equals the live store.

use std::path::{Path, PathBuf};
use std::sync::mpsc::channel;
use xynthex_core::sessions::ExternalAccount;
use xynthex_driver::external::{ExternalFeedSpec, FeedSet};
use xynthex_driver::feed::{Conflation, LatencyModel};
use xynthex_driver::scheduler::Speed;
use xynthex_gateway::diag::Protocol;
use xynthex_history::{Bar, Reader, Settings};
use xynthex_scenarios::rfull::RFullConfig;
use xynthex_scenarios::serve::{GatewayConfig, HistoryConfig, ServeConfig, serve};
use xynthex_types::{AccountId, BaseQ, CashQ, Decimal, FeedId, SimDuration, SimTime};

const EXT: AccountId = AccountId(100);

fn root() -> PathBuf {
    let root =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("history-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&root);
    root
}

fn fresh(name: &str) -> PathBuf {
    let dir = root().join(name);
    let _ = std::fs::remove_dir_all(&dir);
    let mut staging = dir.as_os_str().to_owned();
    staging.push(".diag-staging");
    let _ = std::fs::remove_dir_all(PathBuf::from(staging));
    dir
}

fn config(name: &str, start: SimTime, db: &Path) -> ServeConfig {
    let mut scenario = RFullConfig::seconds(7, 1);
    scenario.start = start;
    scenario.external = vec![ExternalAccount {
        account: EXT,
        cash: CashQ(10_000_000_000_000),
        base: BaseQ(0),
        inbound_latency_ns: 0,
        max_sessions: 1,
        cancel_on_disconnect: true,
        feed: FeedId(1),
    }];
    scenario.external_feeds = vec![ExternalFeedSpec {
        id: 1,
        set: FeedSet::Listed,
        latency: LatencyModel::Fixed(SimDuration(1_000_000)),
        conflation: Conflation::EveryDelta,
    }];
    ServeConfig {
        scenario,
        run_dir: fresh(name),
        speed: Speed::new(Decimal::from(1_000_000)).unwrap(),
        gateway: GatewayConfig {
            secrets: vec![(EXT, b"pw".to_vec())],
            listeners: vec![(Protocol::Ws, "127.0.0.1:0".parse().unwrap())],
            tokens: vec![(EXT, "ws-token".into())],
            stop_grace: std::time::Duration::from_secs(600),
            ..GatewayConfig::default()
        },
        continuity: xynthex_scenarios::serve::Continuity::default(),
        history: Some(HistoryConfig {
            settings: Settings::at(db.to_owned()),
            feed: 1,
        }),
        previous_run: None,
    }
}

fn run(cfg: &ServeConfig) {
    let (_tx, rx) = channel();
    serve(cfg, &rx, |_| Vec::new()).unwrap();
}

/// Each symbol's bars at one timeframe.
type Series = Vec<(String, u64, Vec<Bar>)>;

/// Every symbol's 1 s and 1 m bars, and the gaps.
fn contents(db: &Path) -> (Series, Vec<String>) {
    let r = Reader::new(db);
    let mut out = Vec::new();
    for i in r.instruments().unwrap() {
        for tf in xynthex_history::LEVELS {
            let c = r
                .candles(&i.listing.symbol, tf, 0, u64::MAX, 2_000)
                .unwrap();
            assert!(!c.older);
            out.push((i.listing.symbol.clone(), tf, c.bars));
        }
    }
    let gaps = r
        .gaps(0, u64::MAX)
        .unwrap()
        .into_iter()
        .map(|g| g.reason)
        .collect();
    (out, gaps)
}

/// Every row of every market table, as text, in key order (the accounts'
/// fills are not rebuilt, design section 3.5): the
/// rebuild's equality is row by row (design section 9).
fn rows(db: &Path) -> Vec<(String, Vec<String>)> {
    let c = rusqlite::Connection::open(db).unwrap();
    [
        "instruments ORDER BY symbol",
        "bars ORDER BY symbol, tf, t",
        "index_bars ORDER BY tf, t",
        "funding ORDER BY symbol, t",
        "settlements ORDER BY expiry",
        "gaps ORDER BY t_from, t_to, reason",
    ]
    .iter()
    .map(|q| {
        let mut st = c.prepare(&format!("SELECT * FROM {q}")).unwrap();
        let n = st.column_count();
        let all = st
            .query_map([], |r| {
                (0..n)
                    .map(|i| r.get_ref(i).map(|v| format!("{v:?}")))
                    .collect::<Result<Vec<_>, _>>()
                    .map(|v| v.join("|"))
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        ((*q).to_owned(), all)
    })
    .collect()
}

#[test]
fn runs_continue_go_back_and_rebuild_into_the_store() {
    let db = root().join("live.db");
    let _ = std::fs::remove_file(&db);
    let a = config("run-a", RFullConfig::seconds(7, 1).start, &db);
    run(&a);
    let b = config("run-b", a.scenario.end(), &db);
    run(&b);

    let (bars, gaps) = contents(&db);
    assert!(gaps.is_empty(), "a continuing run leaves no gap: {gaps:?}");
    let ones: Vec<&Bar> = bars
        .iter()
        .filter(|(_, tf, _)| *tf == 1)
        .flat_map(|(_, _, b)| b)
        .collect();
    let in_run = |c: &ServeConfig| {
        ones.iter()
            .filter(|b| b.t >= c.scenario.start.0 && b.t < c.scenario.end().0)
            .count()
    };
    assert!(
        in_run(&a) > 0 && in_run(&b) > 0,
        "both runs' trades are stored"
    );

    // A rebuild from the run directories equals the live store.
    let rebuilt = root().join("rebuilt.db");
    let _ = std::fs::remove_file(&rebuilt);
    xynthex_scenarios::history_rebuild::rebuild(
        &rebuilt,
        &[a.run_dir.clone(), b.run_dir.clone()],
        Some(1),
        false,
    )
    .unwrap();
    assert_eq!(contents(&rebuilt), (bars.clone(), gaps));
    assert_eq!(rows(&rebuilt), rows(&db), "row by row, every table");

    // A run that goes back to the first's start replaces the overlap.
    let c = config("run-c", a.scenario.start, &db);
    run(&c);
    let (after, gaps) = contents(&db);
    assert_eq!(gaps, ["restart"]);
    let latest = after
        .iter()
        .filter(|(_, tf, _)| *tf == 1)
        .flat_map(|(_, _, b)| b)
        .map(|b| b.t)
        .max()
        .unwrap();
    assert!(
        latest < c.scenario.end().0,
        "the second run's bars are gone"
    );

    // A rebuild across the time that went back equals the live store too:
    // the earlier run's open bars are written before the overlap goes.
    let again = root().join("rebuilt-back.db");
    let _ = std::fs::remove_file(&again);
    let dirs = [a.run_dir.clone(), b.run_dir.clone(), c.run_dir.clone()];
    xynthex_scenarios::history_rebuild::rebuild(&again, &dirs, Some(1), false).unwrap();
    assert_eq!(rows(&again), rows(&db), "row by row, across a restart");

    // A store that holds rows is refused unless forced.
    let refused = xynthex_scenarios::history_rebuild::rebuild(&again, &dirs, Some(1), false);
    assert!(refused.is_err_and(|e| e.contains("--force")));
}
