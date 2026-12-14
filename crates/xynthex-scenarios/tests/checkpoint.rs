//! The core checkpoint (XM9 M2; `docs/design/checkpoint.md` 6): split
//! anywhere. A recorded run is replayed with
//! cuts at random instant boundaries: at each, the venue writes
//! `checkpoint.xc`, a venue restored from the file's bytes takes over,
//! and the replay goes on. The output hash must be the uninterrupted
//! run's, and the restored venue's `state_digest` the writer's at every
//! cut. The digest covers every book's resting orders in priority order,
//! so equal digests are equal books on both backends (linear books and
//! option leaves).

use xynthex_core::checkpoint::{Checkpoint, KIND_BOOK, SegmentMeta, state_digest};
use xynthex_driver::scheduler::Afap;
use xynthex_scenarios::library::{
    EXPIRY_PINNING_SEED, FUNDING_SQUEEZE_SEED, JUMP_CRASH_SEED, LIQUIDITY_WITHDRAWAL_SEED,
    VOL_SPIKE_SEED,
};
use xynthex_scenarios::rfull::{
    Counting, Cut, RFullConfig, RFullRun, replay_split, restore_venue, run_with_mode,
};
use xynthex_tape::writer::TapeWriter;
use xynthex_types::SimTime;

/// The cuts of a test: 50 distinct instants of the run (not its last),
/// drawn by SplitMix64 from `seed`, so every cut is an instant boundary
/// with inputs on both sides.
fn cuts(live: &RFullRun, seed: u64, n: usize) -> Vec<SimTime> {
    let recorded = live.recorded.as_deref().expect("recorded inputs");
    let mut instants: Vec<SimTime> = recorded.iter().map(|(_, k, _)| k.t).collect();
    instants.dedup();
    instants.pop();
    assert!(instants.len() >= n, "{} instants", instants.len());
    let mut state = seed;
    let mut next = || {
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    };
    // A partial Fisher-Yates shuffle: the first `n` are a uniform sample.
    for i in 0..n {
        let left = (instants.len() - i) as u64;
        let j = i + usize::try_from(next() % left).unwrap();
        instants.swap(i, j);
    }
    instants.truncate(n);
    instants
}

/// Records `cfg`, replays it with 50 cuts, and checks split anywhere;
/// returns the recorded run and the cuts.
fn split_anywhere(name: &str, cfg: &RFullConfig, seed: u64) -> (RFullRun, Vec<Cut>) {
    let live = run_with_mode(cfg, &mut Afap, true);
    assert_eq!(live.cycles.fatal, None, "{name}");
    let at = cuts(&live, seed, 50);
    let mut writer = TapeWriter::new(Counting::default(), None, Counting::default(), false);
    let (end, done) = replay_split(cfg, live.recorded.as_deref().unwrap(), &at, &mut writer)
        .unwrap_or_else(|e| panic!("{name}: {e}"));
    let sealed = writer.seal().unwrap();
    assert_eq!(done.len(), 50, "{name}: every cut taken");
    for cut in &done {
        assert_eq!(cut.before, cut.after, "{name}: digest at {:?}", cut.t_end);
    }
    assert_eq!(sealed.input_hash, live.tape.input_hash, "{name}: inputs");
    assert_eq!(sealed.output_hash, live.tape.output_hash, "{name}: outputs");
    assert_eq!(
        state_digest(&end).unwrap(),
        state_digest(&live.venue).unwrap(),
        "{name}: the end state"
    );
    let largest = done.iter().map(|c| c.bytes).max().unwrap_or(0);
    let table = live.venue.exchange().exchange().table();
    let entries = table.cl_ord_id_entries();
    let owners = table.cl_ord_id_owners();
    println!(
        "{name}: 50 cuts, largest checkpoint {largest} bytes; client id table {entries} \
         entries for {owners} owners"
    );
    // The compaction holds: agents and the liquidation take dense ids, so
    // the table keeps an entry per owner plus the ids in flight, not one
    // per order of the run (`docs/design/checkpoint.md` 5).
    assert!(
        entries <= owners + CL_ORD_ID_SLACK,
        "{name}: {entries} client id entries for {owners} owners"
    );
    (live, done)
}

/// The client id entries allowed beyond one per owner: ids ahead of a
/// lower one still in flight at the end of a run.
const CL_ORD_ID_SLACK: usize = 4_096;

fn hex(h: &[u8]) -> String {
    h.iter().map(|b| format!("{b:02x}")).collect()
}

/// The end state's checkpoint of `live`, written, read back and restored
/// over a fresh venue of `cfg`: the restored digest is the writer's.
/// Returns the file and its hash.
fn end_checkpoint(cfg: &RFullConfig, live: &RFullRun) -> (Vec<u8>, [u8; 32]) {
    let meta = SegmentMeta {
        t_end: cfg.end(),
        ..SegmentMeta::default()
    };
    let checkpoint = live.venue.checkpoint(meta).unwrap();
    let (file, hash) = checkpoint.to_file().unwrap();
    let (read, _) = Checkpoint::from_file(&file).unwrap();
    let (restored, _) = restore_venue(cfg, &read).unwrap();
    assert_eq!(
        state_digest(&restored).unwrap(),
        checkpoint.state_digest().unwrap()
    );
    (file, hash)
}

/// Split anywhere on a short seeded R-FULL (every agent, linear books and
/// option leaves) in the debug test run. Its end state's checkpoint is the
/// same bytes on every platform: the hash is pinned and both CI jobs
/// (x86_64 Linux and aarch64 macOS) run this test.
#[test]
fn split_anywhere_on_a_short_r_full() {
    let cfg = RFullConfig::seconds(7, 10);
    let (live, _) = split_anywhere("r-full 10 s", &cfg, 1);
    let (file, hash) = end_checkpoint(&cfg, &live);
    println!("r-full 10 s end checkpoint: {} bytes", file.len());
    assert_eq!(hex(&hash), R_FULL_10_S, "checkpoint hash");
}

/// The end state's checkpoint of [`split_anywhere_on_a_short_r_full`].
const R_FULL_10_S: &str = "7abdff774014d989a175388f5fe2115508db2d36aa8b1ec3e790bda14c153d89";

/// The acceptance run of M2: seeded R-FULL over 1,200 s, 50 cuts, then
/// the end state's checkpoint size and its encode and decode times
/// (printed, never asserted: timing belongs to measurements). Minutes in
/// release; `make gate` runs it.
#[test]
#[ignore = "release gate: make gate"]
fn split_anywhere_on_r_full_1200_s() {
    let cfg = RFullConfig::seconds(7, 1_200);
    let (live, _) = split_anywhere("r-full 1200 s", &cfg, 2);
    let meta = SegmentMeta {
        t_end: cfg.end(),
        ..SegmentMeta::default()
    };
    let started = std::time::Instant::now();
    let (file, _) = live.venue.checkpoint(meta).unwrap().to_file().unwrap();
    let encoded = started.elapsed();
    let started = std::time::Instant::now();
    let (read, _) = Checkpoint::from_file(&file).unwrap();
    let (restored, _) = restore_venue(&cfg, &read).unwrap();
    let decoded = started.elapsed();
    assert_eq!(
        state_digest(&restored).unwrap(),
        state_digest(&live.venue).unwrap()
    );
    println!(
        "r-full 1200 s end checkpoint: {} bytes, {} live orders; encode {encoded:?}, \
         decode and restore {decoded:?}",
        file.len(),
        live.venue.exchange().exchange().table().len()
    );
    report("r-full 1200 s", &read);
    let (_, hash) = Checkpoint::from_file(&file).unwrap();
    assert_eq!(hex(&hash), R_FULL_1200_S, "the end checkpoint hash");
}

/// The end checkpoint of [`split_anywhere_on_r_full_1200_s`]: pinned so a
/// change of the state or the encoding at scale is seen (the gate job runs
/// on x86_64 Linux and aarch64 macOS).
const R_FULL_1200_S: &str = "76fe5e8ac064d8324aabe636f5f221394f5adb16eab06d0350f02851f51e40ee";

/// Prints the size of every section (the books summed) of `c`, to record
/// the growth of each table.
fn report(name: &str, c: &Checkpoint) {
    let mut sizes: std::collections::BTreeMap<u16, (usize, usize)> = Default::default();
    for (kind, body) in c.sections() {
        let e = sizes.entry(*kind).or_default();
        e.0 += 1;
        e.1 += body.len();
    }
    let line: Vec<String> = sizes
        .iter()
        .map(|(k, (n, b))| {
            if *k == KIND_BOOK {
                format!("{k:#06x}x{n}={b}")
            } else {
                format!("{k:#06x}={b}")
            }
        })
        .collect();
    println!("{name} sections: {}", line.join(" "));
}

/// The five library scenarios (liquidation, expiries, rolls, the
/// leveraged account): split anywhere on each. `make gate` runs it.
#[test]
#[ignore = "release gate: make gate"]
fn split_anywhere_on_the_five_library_scenarios() {
    for (name, cfg, seed) in [
        ("jump-crash", RFullConfig::jump_crash(JUMP_CRASH_SEED), 11),
        ("vol-spike", RFullConfig::vol_spike(VOL_SPIKE_SEED), 12),
        (
            "funding-squeeze",
            RFullConfig::funding_squeeze(FUNDING_SQUEEZE_SEED),
            13,
        ),
        (
            "expiry-pinning",
            RFullConfig::expiry_pinning(EXPIRY_PINNING_SEED),
            14,
        ),
        (
            "liquidity-withdrawal",
            RFullConfig::liquidity_withdrawal(LIQUIDITY_WITHDRAWAL_SEED),
            15,
        ),
    ] {
        split_anywhere(name, &cfg, seed);
    }
}
