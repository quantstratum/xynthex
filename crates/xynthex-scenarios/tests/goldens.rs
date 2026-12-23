//! The golden scenarios (CORE 9 items 2 and 4, plan section 6 item 4): small
//! fixed runs with stored tape hashes, replayed from their run directories.
//! The golden set is named in plan section 6 item 4. Mode independence (item
//! 5) replays one tape under AFAP and under the driver's paced mode (XM4-05).

use std::time::{Duration, Instant};
use xynthex_core::reference::IndexSource;
use xynthex_driver::scheduler::{ClockMode, Paced, ScriptedWall, Slowed, Speed, SystemWall, Wait};
use xynthex_scenarios::rm2::{Rm2Config, START, run, run_with_mode};
use xynthex_scenarios::run_files::{
    fingerprint_input, replay_dir, replay_dir_with_mode, write_run,
};
use xynthex_types::{Decimal, InstrumentId, SimDuration, SimTime};

#[path = "support/mod.rs"]
mod support;

fn fresh(name: &str) -> support::RunDir {
    support::RunDir::new(name)
}

fn hex(bytes: [u8; 32]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn without_arbitrageur(seed: u64) -> Rm2Config {
    let mut cfg = Rm2Config::short(seed);
    cfg.arbitrageur = false;
    cfg
}

/// Records the run, replays it from its files and compares the stored hashes.
fn check(name: &str, cfg: &Rm2Config, input: &str, output: &str) {
    check_live(name, cfg, &run(cfg), input, output);
}

/// As [`check`], for a run already made (under any clock mode).
fn check_live(
    name: &str,
    cfg: &Rm2Config,
    live: &xynthex_scenarios::rm2::Rm2Run,
    input: &str,
    output: &str,
) {
    let dir = fresh(name);
    let results = write_run(&dir, cfg, live, fingerprint_input())
        .unwrap()
        .results
        .unwrap();
    let replayed = replay_dir(&dir, cfg, &fingerprint_input()).unwrap();
    assert_eq!(replayed.output_hash, results.output_hash, "{name}");
    assert_eq!(hex(results.input_hash), input, "{name} input hash");
    assert_eq!(hex(results.output_hash), output, "{name} output hash");
}

#[test]
fn golden_rm2_short_seed_7() {
    check(
        "golden-7",
        &Rm2Config::short(7),
        "ca3becd50c559053ff5963a9c9b6b2350ecba896429afe10b0f6769be3ff7d7c",
        "cfa9b1fe881a695c7356db44b9a4dc48218b7f40bf5ccea239bdbca723cad789",
    );
}

fn tiny() -> Rm2Config {
    let m = |n: u64| SimDuration::from_millis(n * 60_000).unwrap();
    let mut cfg = Rm2Config::short(7);
    cfg.duration = m(3);
    cfg.expiry = m(2);
    cfg.funding = m(1);
    cfg.strikes = vec![100];
    cfg
}

const TINY_INPUT: &str = "6e9932c3c528e4e4c7a4681254400827d71ced32a1902ed0f2c5d1691a093efe";
const TINY_OUTPUT: &str = "321a58e6ca5fd1323d15bee96bfc3aa8edd9fea4f67aedfc0b3be072700a4330";

#[test]
fn golden_rm2_tiny() {
    check("golden-tiny", &tiny(), TINY_INPUT, TINY_OUTPUT);
}

/// I2 (`docs/design/gateway.md` 11; XM4-05): the paced run with no ingress
/// gives the pinned golden hashes, at two `k` on a scripted wall source,
/// one of them lagging. The run that does not lag takes at least its
/// simulated duration over `k` of scripted wall time.
#[test]
fn golden_rm2_tiny_paced_gives_the_afap_hashes() {
    let cfg = tiny();
    // k = 60: three simulated minutes in three scripted wall seconds, with
    // no lag.
    let (wall, script) = ScriptedWall::new(5_000);
    let mut paced = Paced::new(wall, Speed::new(Decimal::from(60)).unwrap(), START);
    let live = run_with_mode(&cfg, &mut paced);
    check_live("golden-tiny-paced", &cfg, &live, TINY_INPUT, TINY_OUTPUT);
    assert_eq!(paced.lag(), (0, 0));
    assert!(script.get() - 5_000 >= cfg.duration.0 / 60);
    // k = 1000 with each event costing 1 ms of wall: the run lags.
    let (wall, script) = ScriptedWall::new(0);
    let paced = Paced::new(wall, Speed::new(Decimal::from(1_000)).unwrap(), START);
    let mut slow = Slowed {
        inner: paced,
        script,
        cost: 1_000_000,
    };
    let live = run_with_mode(&cfg, &mut slow);
    check_live("golden-tiny-lagging", &cfg, &live, TINY_INPUT, TINY_OUTPUT);
    assert!(slow.inner.lag().1 > 0, "the run did not lag");
}

/// XM3-08: `index.source = spot_book` (ECON 4) and an option mark interval
/// of 2 s (ECON 5), both run parameters of config schema 4, on the tiny run.
fn tiny_spot_book() -> Rm2Config {
    let mut cfg = tiny();
    cfg.index_source = IndexSource::SpotBook {
        spot: InstrumentId(0),
        max_spread_bps: Decimal::new(50, 0),
        max_move_bps: None,
    };
    cfg.option_mark_interval = SimDuration::from_millis(2_000).unwrap();
    cfg
}

#[test]
fn golden_rm2_tiny_spot_book() {
    check(
        "golden-tiny-spot-book",
        &tiny_spot_book(),
        "f596d42b4800eda1cd4dc9560e34ac00e6c00098ecd8777e19fb4a0f6bf996e0",
        "d8cccc80391da4bee60d0342d2a58501611eb31c627497e4800e50a7725289b0",
    );
}

#[test]
fn golden_rm2_short_seed_8() {
    check(
        "golden-8",
        &Rm2Config::short(8),
        "00359aaf1457ea14424118b54bdeab1570f70a27a1429675afee5777ee82ef5f",
        "c511627e731b8a0aedfe96eeb7accf1531fc9383dfc74abefa57c2aba2a4437c",
    );
}

#[test]
fn golden_rm2_short_without_the_arbitrageur() {
    check(
        "golden-control",
        &without_arbitrageur(7),
        "82a31530c66ff90555fcdb74a90067b4f051eeb944cab13545f6fe25129ee815",
        "a23e14338a84fb4b8fa997c16f0de32b55c21d0aae66e845e5c7517f86f57e34",
    );
}

#[test]
fn one_input_tape_replays_to_the_same_hash_afap_and_paced() {
    let cfg = Rm2Config::short(7);
    let live = run(&cfg);
    let dir = fresh("golden-modes");
    let results = write_run(&dir, &cfg, &live, fingerprint_input())
        .unwrap()
        .results
        .unwrap();
    // The driver's paced mode (CORE 4.3; XM4-05) on the real wall clock.
    let k = Speed::new(Decimal::from(960)).unwrap();
    let mut paced = Paced::new(SystemWall::new(), k, START);
    let start = Instant::now();
    let slow = replay_dir_with_mode(&dir, &cfg, &fingerprint_input(), &mut paced).unwrap();
    // Sixteen simulated minutes at k = 960: one wall second, anchored, so
    // the last input waits for its own wall instant.
    assert!(start.elapsed() >= Duration::from_millis(900), "not paced");
    let fast = replay_dir(&dir, &cfg, &fingerprint_input()).unwrap();
    assert_eq!(slow.output_hash, results.output_hash);
    assert_eq!(fast.output_hash, results.output_hash);
    assert_eq!(slow.outputs, fast.outputs);
}

/// A smoke test of `run_with_mode`, not evidence of mode independence.
#[derive(Default)]
struct Observing {
    waits: u64,
}

impl ClockMode for Observing {
    fn wait_until(&mut self, _t: SimTime) -> Wait {
        self.waits += 1;
        Wait::Reached
    }
}

#[test]
fn another_clock_mode_gives_the_same_tape() {
    let cfg = Rm2Config::short(7);
    let afap = run(&cfg);
    let mut mode = Observing::default();
    let other = run_with_mode(&cfg, &mut mode);
    assert!(mode.waits > 0);
    assert_eq!(afap.tape.encoded, other.tape.encoded);
    assert_eq!(afap.tape.inputs, other.tape.inputs);
}

/// The spot-book golden is not the fundamental run under another name: its
/// index differs, and with a 2 s option mark interval it publishes about
/// half the option marks.
#[test]
fn the_spot_book_golden_reads_the_book_and_the_interval() {
    let base = run(&tiny());
    let book = run(&tiny_spot_book());
    let index = |lines: &[String]| -> Vec<String> {
        lines
            .iter()
            .filter(|l| l.contains("Index("))
            .cloned()
            .collect()
    };
    assert_ne!(index(&base.tape.outputs), index(&book.tape.outputs));
    let options = |lines: &[String]| lines.iter().filter(|l| l.contains("OptionBlack76")).count();
    let (a, b) = (options(&base.tape.outputs), options(&book.tape.outputs));
    assert!(
        b > 0 && 2 * b <= a + 2,
        "{a} option marks at 1 s, {b} at 2 s"
    );
}
