# ADR 0007: the throughput target N

Status: accepted (owner, 2026-11-12; proposed in XM3-19). It applies
the rule of `docs/design/core-sequencer.md` section 14 (CORE 14) and
plan decision D11 (a) to the B4 measured on both reference machines. The
owner accepted the resulting N and the vision section 8 amendment, now
applied there. The host-validity statements below stand: neither host
was idle. x86_64 was re-measured on the merged code (`b650b85`) on
2026-11-12: median 0.655, which keeps N = 0.2 (section "Re-measurement
on the merged code (b650b85)").

Successor proposed 2026-11-18: ADR 0018 (XM6-04) specifies the remedy
below and declares the threshold (B4 median at least 1.0 on x86_64).
This ADR stays in force until XM6-16 supersedes it with the new N.

**Superseded by ADR 0018 on 2026-11-19 (XM6-16).** B4 on the merged XM6-15
code (7e02fef) gave an x86_64 median of 1.444 on `linux-ref` (2026-11-19) and
2.882 on the M4 (2026-11-21); N is now 0.5 (ADR 0018, section
"Measurement (XM6-16)"). The measurements and host records below stay as
the history of N = 0.2.

## Context

- CORE 14: N is 0.5 x the B4 median on the slower reference machine,
  rounded down to the 1-2-5 series. If B4 is below 1, the ADR names the
  bottleneck and the remedy (UP-8, a cheaper replica scheme, or fewer
  strikes per chain).
- D11 (a): N is fixed from B4 once the full set and the B4 agents exist,
  before the risk slices; the X-M3 gate reruns B4 on the merged code.
- bench-1 sections 11 and 12: the provisional B4 (60 s, M4 Max, loaded)
  was 0.416 before the admission memo of XM3-18b and 1.700 after it.

## Measurement

CORE 14 method: release build, toolchain 1.99.1 from
`rust-toolchain.toml`, the committed `Cargo.lock`, 5 rounds, median with
p10 and p90; seed 7. Script `bench/b4-reference.sh`; B4 code of
`8978ed4` on both hosts. Raw output:

- `bench/results/x86_64-linux-linux-ref-2026-11-11-b4.md` (with the profile
  and the per-minute host log);
- `bench/results/aarch64-macos-m4max-2026-11-11-b4.md`;
- `bench/results/aarch64-macos-m4max-2026-11-11-diagnose.md` (the M4
  replica sweeps and the BENCH-1 check of bench-1 section 13).

### Machines

| Item | x86_64 Linux | aarch64 macOS |
|---|---|---|
| Host | `linux-ref`, bare metal, over ssh | `m4-host`, CI runner `m4-runner` (jobs 26734 and 26745) |
| CPU | Intel Core i7-12650H: 6 P cores (logical 0 to 11), 4 E cores (12 to 15), up to 4.7 GHz | Apple M4 Max, 12 P + 4 E |
| RAM | 30 GiB | 64 GiB |
| OS | Ubuntu, Linux 7.0.0-43 | macOS 27.2 (26B123) |
| Governor | `performance` (`intel_pstate`) | not applicable; AC power |
| Pinning | `taskset -c 2`, a P core | none possible on macOS |
| Rust | rustc 1.99.1 (58cf8f9c3 2026-10-13) | the same |

### Host validity: neither host met the idle rule of CORE 14

- **linux-ref.** The host also runs the GitHub Actions runner of another
  project (tessera-rl), left running by the owner's decision. Its jobs
  (pytest, python, rustc, cc1plus, go, link, `Runner.Worker`) ran at
  least from 14:52Z, when the per-minute log starts (a pytest then had 8
  minutes of run time), to 19:44Z, the last go and link build burst. They
  ran on other cores than the pinned one, but share the last level
  cache, memory bandwidth and the package turbo budget. The full B4
  rounds, with the 1 minute load average from that log; a minute counts
  as busy when any process other than `b4` (and the periodic `systemd`
  wake-up of up to 14 %) used more than 1 % of a CPU:

  | Round | Window (UTC) | Minutes with other jobs | Load, mean / max | N |
  |---|---|---|---|---|
  | 0 | 14:28 to 16:10 | 46 of 78 logged (none before 14:52) | 3.73 / 9.43 | 0.626 |
  | 1 | 16:10 to 17:48 | 49 of 98 | 3.19 / 10.31 | 0.664 |
  | 2 | 17:48 to 19:23 | 40 of 95 | 2.73 / 7.89 | 0.682 |
  | 3 | 19:23 to 20:48 | 12 of 85 (to 19:44) | 1.38 / 3.70 | 0.760 |
  | 4 | 20:48 to 22:13 | 0 of 85 | 1.01 / 1.11 | 0.760 |

  The effect is visible: rounds 0 to 2 are 10 % to 18 % slower than the
  two quiet rounds, which agree with each other to three digits (round 3
  overlapped the last 21 minutes of builds). The sweeps ran from 12:32Z
  to 14:28Z and from 22:14Z to 22:40Z. For the first set the load is
  known only at the block boundaries, and nothing records what ran
  between them: 1.30 at 12:37Z, 1.01 1.11 1.52 at 13:25Z, 1.19 to 1.16 at
  13:30Z to 13:42Z, 1.00 1.48 1.87 at 14:04Z and 1.97 2.27 1.79 at 14:28Z
  (the first block's 6.6 is the build just before it). The blocks whose
  boundaries show load above the benchmark's own 1 (refresh 100 ms,
  4 options makers, 3 levels) also have the widest round spreads, so they
  may be disturbed; the base, refresh 1 s and 5 s, 2 makers, and the
  replica sweeps of 22:14Z to 22:40Z (1 minute load 0.55 to 1.56 in the
  per-minute log, no other job) are the
  cleaner figures.
- **m4-host.** The load is known only at block boundaries (the
  script's headers): there is no per-round record. Two system daemons
  held about 1.5 cores at every boundary (`audiomxd` 0.8 to 1.1,
  `configd` 0.4). Other compute at the boundaries: a macOS virtual
  machine at 0.16 to 2.06 cores, a test binary of another project at 2.9 to
  3.0 cores at 12:57Z and 17:54Z, another (`strength-…`) at 1.0, two
  `rustc` at 0.5 each, `mds_stores` at 0.97 and `Runner.Worker` at 0.32.
  The 1 minute load was 3 to 20.77 at the sweep boundaries; for the full
  B4 there are two samples only, 3.12 at its start (13:28Z) and 11.05 at
  its end (16:56Z). The runner runs one job at a time (`concurrent = 1`,
  shell executor, the job at normal priority), so no other CI job
  overlapped; the compute above is outside CI. The short base gave 1.835
  at 12:32Z and 1.985 at 17:43Z, over 5 h apart: about 8 % of host
  noise.

In all tables p10 and p90 over 5 rounds are the 1st and the 4th of the
sorted rounds (the harness takes rank `(5 - 1) x q`).

So these figures do not meet CORE 14's idle host rule. They are recorded
as measured; the rule for N below is applied to them, and the margin of
the 1-2-5 rounding covers the noise (next section).

### Full B4 (5 min warm-up, 1 measured hour, refresh off, requote 1 s)

| Host | N median (p10, p90) | Rounds | inputs/s | outputs/s | Peak RSS | Tape bytes per sim-s |
|---|---|---|---|---|---|---|
| x86_64 | 0.682 (0.626, 0.760) | 0.626, 0.664, 0.682, 0.760, 0.760 | 833 | 3,164 | 172 MiB | 381,261 |
| aarch64 | 1.561 (1.430, 1.575) | 1.430, 1.495, 1.561, 1.658, 1.575 | 1,906 | 7,239 | 227 MiB | 381,261 |

Per run on both: 351,368 accepted orders, 3,660 rejections (reported
apart), 353,128 fills, no fill at the options maker's floor, 195,211 noise
orders with none late, 3,901 requotes. The x86_64 host is the slower one
on every configuration, at 0.42 (refresh 100 ms) to 0.63 (3 levels) of
the M4.

### Sweeps (1 simulated minute, no warm-up, 5 rounds; N median (p10, p90))

| Run | x86_64 | aarch64 |
|---|---|---|
| base (refresh off, 1 s, 1 maker, 1 level) | 0.967 (0.967, 0.967) | 1.835 (1.626, 1.861) |
| requote 100 ms, refresh on | 0.107 (0.093, 0.111) | 0.253 (0.249, 0.258) |
| requote 1 s, refresh on | 0.882 (0.882, 0.883) | 1.687 (1.597, 1.688) |
| requote 5 s, refresh on | 2.479 (2.464, 2.480) | 4.009 (3.979, 4.087) |
| 2 options makers | 0.509 (0.507, 0.509) | 1.027 (0.950, 1.028) |
| 4 options makers | 0.237 (0.211, 0.249) | 0.518 (0.507, 0.522) |
| 3 levels a side | 0.214 (0.182, 0.214) | 0.340 (0.340, 0.340) |
| base, replica run | 0.971 (0.969, 0.971) | 1.985 (1.929, 1.995) |
| 4 feeds | 0.967 (0.966, 0.967) | 2.026 (1.807, 2.028) |
| 16 feeds | 0.953 (0.952, 0.953) | 1.995 (1.647, 2.036) |
| 10 latency agents | 0.956 (0.956, 0.957) | 1.987 (1.867, 1.987) |
| 50 latency agents | 0.910 (0.908, 0.910) | 1.935 (1.785, 1.936) |

Two readings matter for N:

- **The hour is slower than the minute.** The quiet full rounds on
  x86_64 give 0.760 against 0.967 for the first minute (21 % lower); the
  M4 shows the same (1.56 against 1.84). The cause is a hypothesis, not
  measured: the state the run accumulates over the hour (positions and
  fills in the ledger, the memo tables); the only profile is of the first
  minute. Either way only the full B4 can fix N.
- **The sweeps scale with the makers' resting orders.** Two makers halve
  N, four quarter it; three levels a side cut it 4.5 times (x86_64) and
  5.4 times (M4); refresh at 100 ms cuts it 9 times (x86_64) and 7 times
  (M4). Feeds and latency agents cost at most 6 % (50 agents on x86_64): replicas are not the
  bottleneck.

### Portability

Every round on each host gave the same input and output tape hashes, and
the two hosts gave the same hashes for every configuration they both ran:
the 7 sweeps, the 4 replica sweeps (equal to the base, since replicas
write no input) and the full B4 (input
`23442e192c4f85ad9865af1d0d3362d37e5d19e890e81030a9a8aedc28c6b1a1`, output
`32ff42271ec7e78ab318d6379bcc18f94a1783d752d5c1910ea3f909d37eb4e1`).

## Re-measurement on the merged code (b650b85)

2026-11-12. The full B4 on `linux-ref` at `b650b85` (main after XM3-20d,
so with XM3-13 and the rest of X-M3), by the same method, directory,
toolchain and pinning (`taskset -c 2`) as above; the per-minute load and
the busiest processes come from `bench/b4-reference.sh` itself
(`SAMPLE_SECONDS` 60). Raw output and log:
`bench/results/x86_64-linux-linux-ref-2026-11-12-b4-b650b85.md`.

| Round | Window (UTC) | Minutes with other jobs | Load, mean / max | N |
|---|---|---|---|---|
| 0 | 05:54 to 07:24 | 27 of 90 | 1.89 / 6.56 | 0.715 |
| 1 | 07:24 to 09:02 | 60 of 98 | 2.68 / 7.18 | 0.655 |
| 2 | 09:02 to 10:37 | 49 of 95 | 2.49 / 8.82 | 0.676 |
| 3 | 10:37 to 12:16 | 61 of 99 | 2.67 / 7.11 | 0.645 |
| 4 | 12:16 to 13:58 | 75 of 101 | 2.76 / 6.79 | 0.633 |

A minute counts as busy by the rule above (any process other than `b4`
above 1 % of a CPU, the `systemd` wake-up excepted).

- **Median 0.655 (p10 0.633, p90 0.676)**, against 0.682 (0.626, 0.760)
  at `8978ed4`: 4.0 % lower, inside the 20 % band of XM3-21. Per run the
  counts are those of the earlier run (351,368 accepted, 3,660 rejected,
  353,128 fills, 195,211 noise orders, none late, 3,901 requotes),
  peak RSS 171 to 172 MiB.
- **Hashes.** All 5 rounds gave input
  `23442e192c4f85ad9865af1d0d3362d37e5d19e890e81030a9a8aedc28c6b1a1` and
  output `32ff42271ec7e78ab318d6379bcc18f94a1783d752d5c1910ea3f909d37eb4e1`,
  equal to the full B4 at `8978ed4`: the workload is unchanged. A
  one-minute base run before it also gave the base hashes recorded at
  `8978ed4`.
- **N.** 0.5 x 0.655 = 0.33, rounded down on the 1-2-5 series to 0.2:
  N is unchanged. The rule keeps N = 0.2 for any x86_64 median from 0.4
  up to below 1.0. Gate item 6's figure is now measured on the merged
  code on the slower reference machine (x86_64); its idle-host condition
  was not met (no round was quiet); N = 0.2 holds with a wide margin
  (median 0.655 against the 0.4 threshold).
- **Host validity.** The host was not idle, and less idle than for the
  earlier run: the tessera-rl runner (python, pytest, `Runner.Worker`,
  rustc, cargo) ran jobs in every round, in 27 to 75 of each round's
  minutes, with a mean 1 minute load of 1.89 to 2.76 against the
  benchmark's own 1. Unlike the earlier run, no round was quiet, so
  there is no idle figure to compare with the quiet 0.760 of
  `8978ed4`. The median is 4.0 % lower on a busier host, so this
  measurement cannot separate the effect of the load from that of the
  code. It does not meet the idle rule of CORE 14.

## Decision

- **N = 0.2 simulated seconds per wall second** (accepted 2026-11-12). The slower
  machine is x86_64 with a median of 0.682: 0.5 x 0.682 = 0.341, rounded
  down on the 1-2-5 series to 0.2. The quiet rounds alone (0.760) give
  0.38 and the same 0.2, so the host noise does not change the result.
  The M4 alone would give 0.5 x 1.561 = 0.78, so 0.5.
- **The regression baseline of XM3-21** (nightly B4, failure on a drop of
  more than 20 %) is per machine and by one rule, the full B4 median:
  0.682 on `linux-ref` and 1.561 on the M4. Both medians include loaded
  rounds; the quiet linux-ref rounds (0.760) are 11 % higher, inside the
  20 % band.

## Bottleneck and remedy

**B4 is below 1 on x86_64** (0.68 to 0.76), so the full set does not run
in real time on that machine; it does on the M4 (1.56).

- **Bottleneck: pre-trade admission.** A `perf record` of a 1 minute base
  run on linux-ref (N 0.966, 499 Hz, self time) puts the top of the profile
  in the admission path: `risk::Gate::check` 16.1 %, the ledger memo
  lookups (`Memo::cash` 10.0 %, `Memo::value` 9.5 %, `Memo::fee` 4.9 %,
  `Memo::margin` 0.8 %), `Ledger::pre_trade` 8.1 %, B-tree walks keyed by
  instrument 7.7 %, `collateral_view` 2.8 %, `margins` 2.8 %: 63 % in
  named admission functions. The parity arbitrageur appears too, at
  about 3.2 % (`arbitrage_rs::wide::U768::checked_mul` 2.7 %,
  `arbitrage_rs::units::Quantity::floor_to_lot` 0.5 %). A further 17 % is
  in `rust_decimal` arithmetic and comparisons; the profile has no call
  graph that resolves through them, so how much of it is admission (the
  memo keys and the exact terms) and how much is agent side is not
  measured. Books, replicas and the tape do not appear in the top 25.
  The bottleneck therefore lies outside B1 to B3, where CORE 14 says to
  look for it: those benchmarks measure books, the scheduler and the tape,
  not the ledger. This is the cost bench-1 section 12 left: each
  admission is still linear in the account's resting orders (a memo
  lookup for each), and the options maker rests about 1,280 orders. The
  sweeps agree: the cost follows makers x levels x requote rate.
- **Remedy (proposed).** Aggregates of the reservation and margin terms
  kept per account and instrument (the "further step" of bench-1 section
  12), so that admission costs a constant in the resting orders, with the
  same exact results (the XM3-18b property test against the full
  recomputation extends to it). It is none of the three CORE 14 names:
  UP-8 and the replica scheme do not touch the measured cost (replicas
  cost at most about 6 %), and fewer strikes per chain would cut the quote count
  but change the instrument set vision 2 fixes. XM3-13 (the scenario
  margin rule) must measure its own admission cost against this baseline.

## Consequences

- The measurement is of `8978ed4`, before XM3-13 (the scenario margin
  rule, on main at `ca29b5f`). By D11 (a) the X-M3 gate reruns B4 on the
  merged code: done on x86_64 at `b650b85` on 2026-11-12 (median 0.655,
  N unchanged; section "Re-measurement on the merged code (b650b85)").

- N = 0.2 is the gate figure until the remedy lands; after it, B4 is
  rerun on both machines and this ADR is superseded with the new N.
- XM3-21: the nightly B4 records the host load and the busiest processes
  once a minute, as `bench/b4-reference.sh` now does (`SAMPLE_SECONDS`;
  the linux-ref log of this ADR came from an ad hoc logger of the same
  form, the M4 runs had boundary samples only), and a run on a loaded host is reported
  as such, not as a regression. `docs/ci.md` names the host.
- The M4 BENCH-1 slowdown of bench-1 section 10.5 does not reproduce
  (bench-1 section 13): the dependency change is ruled out; the cause of
  the 2026-11-10 figures is not identified, and is consistent with host
  state.
- Vision section 8 amendment: accepted by the owner on 2026-11-12 and
  applied.
- A strictly idle rerun on both hosts (CORE 14) remains open: on linux-ref it
  needs the other project's runner paused, on the M4 the system daemons
  quiet; both are the owner's decision.
