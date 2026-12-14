//! A run closed by the asynchronous seal and not yet verified is not a
//! sealed episode (`docs/design/seal-async.md` 7, test 8).

use xynthex_driver::scheduler::Afap;
use xynthex_rl_py::{Error, sealed};
use xynthex_scenarios::rfull::{RFullConfig, run_with_mode};
use xynthex_scenarios::run_files::fingerprint_input;
use xynthex_scenarios::seal_async::{close, commit, verify};
use xynthex_types::Decimal;

#[test]
fn a_closed_run_is_refused_until_it_is_verified() {
    let cfg = light(RFullConfig::seconds(11, 5));
    let live = run_with_mode(&cfg, &mut Afap, true);
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("rl-py-pending-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let closed = close(&dir, &cfg, &live, fingerprint_input(), Decimal::ONE).unwrap();
    commit(&dir, &closed.manifest).unwrap();
    // Refused for want of `manifest.xm`, the closed files there.
    assert!(dir.join("pending.json").is_file() && dir.join("inputs.xt").is_file());
    match sealed(&dir) {
        Err(Error::Manifest(e)) => assert!(e.contains("No such file"), "{e}"),
        other => panic!("not refused for its manifest: {other:?}"),
    }
    verify(&dir, &fingerprint_input(), false, false).unwrap();
    assert!(sealed(&dir).is_ok());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A light venue (as the `serve` tests use): a debug build replays it fast.
fn light(base: RFullConfig) -> RFullConfig {
    let mut s = base;
    s.options_mms = 1;
    s.extra_feeds = 0;
    s.latency_agents = 0;
    s.noise_traders = 1;
    s.arbitrageur = false;
    s.strikes.count = 2;
    s
}
