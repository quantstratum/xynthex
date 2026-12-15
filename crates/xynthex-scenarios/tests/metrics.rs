//! XM5-13: the metrics of R-M2 short from its tape alone (DES-METRICS).

#[path = "support/mod.rs"]
mod support;

use xynthex_core::ledger::Cause;
use xynthex_metrics::parity::ChainReport;
use xynthex_metrics::pnl::Intervals;
use xynthex_metrics::pnl::{PnlParams, pnl};
use xynthex_metrics::results;
use xynthex_metrics::tape::{Step, journal_by_input, parity, parity_chains};
use xynthex_scenarios::rm2::{
    Rm2Config, parity_chains as rm2_chains, reference_intervals, replay_outputs, run,
};
use xynthex_scenarios::run_files::{fingerprint_input, replay_run_dir, write_run};
use xynthex_scenarios::stable::Stable;
use xynthex_types::Decimal;
use xynthex_types::xenc::to_bytes;

#[test]
fn rm2_short_metrics_come_from_the_tape() {
    let cfg = Rm2Config::short(7);
    let live = run(&cfg);
    // The run as a directory, read back: its inputs and its journal frames
    // come from the tape, not from the live ledger.
    let dir = support::RunDir::new("xm5-13-metrics");
    write_run(dir.path(), &cfg, &live, fingerprint_input()).expect("write");
    let tape = replay_run_dir(dir.path(), &fingerprint_input()).expect("replay dir");
    // The output values: a replay of the taped inputs, whose encoding is
    // the tape's outputs, which `replay_run_dir` checked against the sealed
    // `output_hash`.
    let outputs = replay_outputs(&cfg, &tape.recorded).expect("replay");
    let encoded: Vec<(u64, Vec<u8>)> = tape
        .recorded
        .iter()
        .zip(&outputs)
        .flat_map(|(r, o)| {
            o.iter()
                .map(move |o| (r.seq, to_bytes(&Stable(o)).expect("encode")))
        })
        .collect();
    assert_eq!(encoded, live.tape.encoded);
    // Each input's journal frames, by the writer's rule: an entry follows
    // the first input at or after its seq, so the endowments (seq 0) belong
    // to the first input.
    let groups =
        journal_by_input(tape.recorded.iter().map(|r| r.seq), &tape.journal).expect("journal");
    assert!(groups[0].iter().any(|e| e.cause == Cause::Endowment));
    let steps = || {
        tape.recorded
            .iter()
            .zip(&outputs)
            .zip(&groups)
            .map(|((r, o), j)| Step {
                seq: r.seq,
                t: r.key.t,
                input: &r.input,
                outputs: o,
                journal: j,
            })
    };

    // The X-M2 parity figures of `gate.rs`, unchanged. Executions are the
    // arbitrageur's records, not the tape's, and stay out of the results.
    let chains = rm2_chains(&cfg).expect("q_min");
    assert_eq!(chains.len(), 1);
    let chain = &chains[0];
    assert!(chain.gated);
    let from_tape = parity(steps(), chain);
    let mut gate = live.report.clone();
    for r in gate.strikes.values_mut() {
        r.executions = 0;
    }
    assert_eq!(from_tape, gate);
    assert!(from_tape.strikes.values().any(|r| r.applicable > 0));

    // The PnL components reconcile to the ledger: a zero residual on every
    // lane with no settlement, and settlement rounding within half a
    // quantum per settled lane (DES-METRICS 3.5).
    // Each lane's `D_max` is its reference price interval: 1 s for every
    // kind in R-M2, the default.
    assert_eq!(reference_intervals(&cfg), Intervals::default());
    let report = pnl(steps(), &PnlParams::default()).expect("pnl");
    assert!(!report.accounts.is_empty());
    // XM5-16b, the rows of DES-METRICS 9.1. The ledger equity rounding is
    // within its bound on every account.
    for a in &report.accounts {
        assert!(a.equity_rounding.within_bound(), "{:?}", a.equity_rounding);
    }
    // Resting and never rested orders partition each lane's orders, and
    // the account's figures are the sums of its lanes.
    let mut rested = 0;
    for a in &report.accounts {
        let mut sums = [0_u64; 2];
        for l in &a.lanes {
            let [r, n] = &l.orders_by_resting;
            assert_eq!(r.orders + n.orders, l.orders.orders);
            assert_eq!(r.filled_orders + n.filled_orders, l.orders.filled_orders);
            assert_eq!(
                r.accepted_quantity + n.accepted_quantity,
                l.orders.accepted_quantity
            );
            assert_eq!(
                r.filled_quantity + n.filled_quantity,
                l.orders.filled_quantity
            );
            sums[0] += r.orders;
            sums[1] += n.orders;
        }
        assert_eq!(a.orders_by_resting[0].orders, sums[0]);
        assert_eq!(a.orders_by_resting[1].orders, sums[1]);
        rested += sums[0];
        // Fill quality per account: one row per horizon, its fills and
        // measured volume the sums of its lanes'.
        assert_eq!(a.quality.len(), 3);
        for (i, q) in a.quality.iter().enumerate() {
            let fills: u64 = a.lanes.iter().map(|l| l.quality[i].all.fills).sum();
            let volume: Decimal = a
                .lanes
                .iter()
                .map(|l| l.quality[i].all.measured_volume)
                .sum();
            assert_eq!(q.sides[0].fills, fills);
            assert_eq!(q.sides[0].measured_volume, volume);
            if let [l] = &a.lanes[..] {
                let lq = &l.quality[i].all;
                assert_eq!(q.sides[0].signed_markout, lq.signed_markout);
                assert_eq!(q.sides[0].price_impact, lq.price_impact);
            }
        }
    }
    assert!(rested > 0);
    let half = Decimal::new(5, 7);
    for a in &report.accounts {
        assert!(a.residuals.is_zero(), "{:?} {:?}", a.account, a.residuals);
        for l in &a.lanes {
            assert!(l.attribution.settlement_rounding.abs() <= half, "{l:?}");
        }
    }
    let fills: u64 = report
        .accounts
        .iter()
        .map(|a| a.attribution.all_lanes.fills)
        .sum();
    assert!(fills > 0);

    // The results file: byte equal when computed twice, and the same hash
    // on both reference targets, since both CI jobs run this test.
    let reports = [ChainReport {
        expiry: chain.expiry,
        gated: true,
        report: from_tape.clone(),
    }];
    let file = results::write(&report, &reports).expect("results");
    let again = results::write(
        &pnl(steps(), &PnlParams::default()).expect("pnl"),
        &parity_chains(steps, &chains),
    )
    .expect("results");
    assert_eq!(file.bytes, again.bytes);
    // XM5-09b: the account figures read back from the file.
    let read = results::read_accounts(&file.bytes).expect("read back");
    assert_eq!(read.len(), report.accounts.len());
    for (r, a) in read.iter().zip(&report.accounts) {
        assert_eq!(r.account, a.account);
        assert_eq!(r.net_pnl, a.attribution.net_pnl);
        assert_eq!(r.ledger_net, a.ledger_net);
        assert_eq!(r.fills, a.attribution.all_lanes.fills);
        assert_eq!(r.orders, a.attribution.all_lanes.orders.orders);
    }
    let mut cut = file.bytes.clone();
    cut.pop();
    assert!(results::read_accounts(&cut).is_err());
    // XM5-16: the whole file read back.
    let whole = results::read(&file.bytes).expect("read whole");
    assert_eq!(whole.summaries(), read);
    assert_eq!(whole.window, report.window);
    for (w, a) in whole.accounts.iter().zip(&report.accounts) {
        assert_eq!(w.lanes.len(), a.lanes.len());
        for (wl, l) in w.lanes.iter().zip(&a.lanes) {
            assert_eq!(wl.instrument, l.instrument);
            assert_eq!(wl.fills, l.fills);
            assert_eq!(wl.volume, l.volume);
            assert_eq!(wl.attribution.net, l.attribution.net_pnl);
            assert_eq!(wl.orders.orders, l.orders.orders);
            assert_eq!(wl.quality.len(), l.quality.len());
        }
        assert_eq!(w.residuals[2], a.residuals.net_pnl);
        assert_eq!(w.quality.len(), a.quality.len());
        for (wq, q) in w.quality.iter().zip(&a.quality) {
            assert_eq!(
                (wq.horizon, wq.sides, wq.flagged),
                (q.horizon, q.sides, q.flagged)
            );
        }
        assert_eq!(w.orders_by_resting[0].orders, a.orders_by_resting[0].orders);
        assert_eq!(w.equity_rounding, a.equity_rounding.rounding);
        assert_eq!(w.equity_bound, a.equity_rounding.bound);
        assert_eq!(w.open_lanes, a.equity_rounding.open_lanes);
    }
    let [p] = &whole.parity[..] else {
        panic!("one parity frame");
    };
    assert_eq!((p.expiry, p.gated), (chain.expiry, true));
    assert_eq!(p.max_dispersion, from_tape.max_dispersion);
    assert_eq!(p.strikes.len(), from_tape.strikes.len());
    for (w, (k, r)) in p.strikes.iter().zip(&from_tape.strikes) {
        assert_eq!(w.strike, *k);
        assert_eq!(w.counts[0], r.sampled);
        assert_eq!(w.counts[2], r.applicable);
        assert_eq!(w.max_deviation, r.max_deviation);
    }
    assert!(results::read(&cut).is_err());
    assert_eq!(file.hash, *blake3::hash(&file.bytes).as_bytes());
    println!(
        "results.xr {} bytes, blake3 {}",
        file.bytes.len(),
        hex(&file.hash)
    );
    // The header records the crate version that wrote the file; the golden
    // pins it at 0.1.0 (see `GOLDEN_RESULTS`).
    let (pinned, rewritten) = support::frames_at_pinned_version(&file.bytes, 1);
    assert_eq!(rewritten, 1, "the header's crate version");
    assert_eq!(
        results::read(&pinned).expect("read pinned").version,
        support::PINNED_VERSION
    );
    let pinned_hash = *blake3::hash(&pinned).as_bytes();
    println!(
        "results.xr at version {}: {} bytes, blake3 {}",
        support::PINNED_VERSION,
        pinned.len(),
        hex(&pinned_hash)
    );
    assert_eq!((pinned.len(), hex(&pinned_hash).as_str()), GOLDEN_RESULTS);
}

// Schema 2 (XM5-16b): the one move of this golden with the schema.
// XM6-18: q_min of one package per leg moves the parity counts.
// Pinned at crate version 0.1.0, which the header records: the test
// compares the file with that version written in its header, so a release
// does not move it (v1.0.0 to 1.0.16 failed here on the version alone).
const GOLDEN_RESULTS: (usize, &str) = (
    97_757,
    "54a15dcec34992be9b8094068a16cdd46e836b14eca586187475a451664b4dda",
);

fn hex(h: &[u8; 32]) -> String {
    h.iter().map(|b| format!("{b:02x}")).collect()
}
