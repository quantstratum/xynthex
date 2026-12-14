# BENCH-1: books, scheduler and tape (B1 to B3)

Status: proposed (M1, BENCH-1; pending consensus of COORDINATOR, REVIEWER-2
and REVIEWER). It feeds ADR 0007, which fixes N for vision section 8.

This document reports workloads B1 to B3 of the benchmark plan in
`docs/design/core-sequencer.md` section 14, measured on aarch64 macOS. It
lists what must be repeated on x86_64 Linux.

B4 and B5 (end to end) are not part of this MR. The rule in section 14
fixes N from B4. The N in section 6 is therefore a conditional estimate,
used as a target. It may go down after B4, B5 or the x86_64 run, and this
measurement does not close ADR 0007 or the vision section 8 performance
criterion.

## 1. Harness

The harness is `bench/` (crate `xynthex-bench`, standalone, edition 2024).

| Item | Value |
|---|---|
| Run it | `make -C bench bench` (5 rounds) or `make -C bench bench-quick`; `cargo run --release -- [all\|b1\|b2\|b3] --rounds N [--quick] [--seed S]` |
| Checks | `make -C bench pre-push`: `cargo fmt --check`, `cargo clippy --all-targets -D warnings`, `cargo test --release` (18 tests) |
| Toolchain | `bench/rust-toolchain.toml`: 1.99.1 |
| Profile | release, `lto = "fat"`, `codegen-units = 1`, `opt-level = 3` |
| Dependencies | MAJOR.MINOR requirements, exact versions in `bench/Cargo.lock`: orderbook-rs 0.15.0, option-chain-orderbook 0.14.0, pricelevel 0.10.2, expiration_date 0.5.0, blake3 1.8.7, crc32c 0.6.8, hdrhistogram 7.6.0, chrono 0.4.45 |

**Upstream line.**

- **OCOB.** The pin `74e93ec` is the tag `v0.14.0`, the crates.io release.
- **orderbook-rs.** The pin `54df8eb` is after the 0.15.0 release. It
  differs from 0.15.0 in `src/` only by `AtomicU64::fetch_update` to
  `try_update` (`git diff v0.15.0 54df8eb -- src`: 8 files, 27/27 lines, all
  of that rename), which does the same work. The harness therefore uses the
  crates.io release, as vision 4.8 requires ("released before merge"), and
  its numbers stand for the pin.

**Determinism of the load and validity checks.**

- A seeded SplitMix64 drives every workload, so a given seed issues the same
  operations in the same order.
- Tests check that the same seed gives the same scheduler checksum and the
  same trade count across backends.
- **Hash agreement.** Every B3 mode that hashes must give the same input
  hash and the same output hash, in every round. The runner checks this
  (`b3::check_hashes`) and exits non-zero on a mismatch; a test checks that
  a mismatch is detected.
- **Read-back check.** In the two writing modes, the runner reads the
  written files back and checks their BLAKE3 against the streaming hash.
  This is an independent check of the persisted bytes.
- **Portability vector.** A test pins the hashes of the `--quick` B3 load
  (default seed 1482247764, 200,000 inputs): input
  `fc82fbd2267ecb3aece44f6c906ebddcb8fed3dd072d8b2574dce05899b98d34`,
  output `9a5a2624a4d700630f917c97c03fc1344bb4f8a7b56d701ac31547120b6081b2`.
  On x86_64, `make -C bench pre-push` therefore fails if the load generator
  or `xenc` is not portable, without anyone reading the output.
- **Book errors.** B1 counts every book error, and none is expected: every
  IOC and collar order is 1 lot at the touch against at least 1 lot
  resting, so it fills completely. A run with any error fails and exits
  non-zero. A test injects an error and checks that the run fails.

**Method** (section 14):

- 5 rounds; batch figures are the median with p10 and p90 over rounds.
- Every B1 and B2 round runs twice with the same seed. The batch pass has no
  per-op timer. The latency pass wraps each op in `Instant::now()` and
  records an HDR histogram; its p50 and p99 are medians over rounds.
- B1 warms up for 10 % of the steps before measuring, and B3 runs an
  unmeasured warm-up pass.

## 2. Machine (aarch64 macOS)

| Item | Value |
|---|---|
| CPU | Apple M4 Max, 16 cores (12 performance + 4 efficiency) |
| RAM | 64 GiB |
| OS | macOS 27.0.1 (Darwin 27.0.0), arm64 |
| Rust | rustc 1.99.1 (58cf8f9c3 2026-10-13), cargo 1.99.1 |
| Power | AC |
| Load average | 2.28 / 2.55 / 2.43 before, 2.97 / 2.71 / 2.51 after |
| Wall time | 3 min 51 s for the full run (`all --rounds 5`), exit 0 |
| Raw output | `bench/results/aarch64-macos-m4max-2026-11-01.md` |

The reported run is the second full run, made with the strict error
counting and the hash checks of section 1. A first full run, before those
changes, gave figures within 2 % of these.

**Caveats for this machine.**

- **Not idle.** Other agent sessions were running (load about 2.5 of 16
  cores). The p10 to p90 spread of the batch figures stays within 5 %,
  which suggests the interference was small. Section 14 asks for an idle
  machine, so these figures can support only the provisional estimate of
  section 6. ADR 0007 must take its figures from idle runs on both
  reference machines.
- **Unpinned threads.** macOS does not pin threads, and a performance or
  efficiency core assignment cannot be forced.
- **Timer resolution.** `Instant` ticks at 24 MHz (41.7 ns), so per-op p50
  and p99 are quantised to multiples of about 41.7 ns. The reported "timer
  overhead 1 ns" means that an `Instant` pair usually falls within one
  tick. Batch figures are not affected.

## 3. B1: router plus books

**Setup.**

- **Router.** A dense `Vec` of 647 slots (DES-CORE section 8.1).
- **Leaf variants.** 7 linear `orderbook-rs` books (spot, 5 futures, perp)
  and 640 OCOB leaves: 8 expiries x 40 strikes x C/P. The leaves are
  created through `UnderlyingOrderBookManager`, `get_or_create_expiration`
  and `get_or_create_strike`, with a settable `SimBookClock` installed
  before creation (DES-CORE section 3.2).
- **Raw variants.** All 647 slots are plain `orderbook-rs` books.
- **Initial book.** `depth` maker levels per side, one order of 10 lots per
  level, at fixed ticks around a mid.
- **Calls.** Linear books submit through `add_order_with_committed` and
  `submit_market_order_with_committed`. Leaves use
  `add_limit_order_with_tif_and_user_full`. A size-down goes through
  `update_order(UpdateQuantity)`, via `inner()` on leaves, as DES-CORE
  section 8.3.2 allows. On leaves a market order is a collar IOC (best
  opposite price plus or minus 5 ticks).

**Load per step.** A uniformly chosen book and side, then:

- 60 % requote of a random level (cancel plus add, DES-CORE section 8.3.2
  price-change replace);
- 15 % same-price size-down;
- 10 % passive add of 1 lot joining a level, then its cancel;
- 10 % IOC of 1 lot at the touch;
- 5 % market or collar order of 1 lot.

A maker filled to zero is refilled (one add). A step makes 1.70 book calls
on average.

**Correctness.** Each variant ends with every book's resting quantity per
level equal to the harness ladder. All variants returned 0 book errors,
under the strict counting of section 1, and 165,582 trades per round, the
same for every backend.

**Variants and what they isolate:**

| Variant | Content | Isolates |
|---|---|---|
| raw | plain books | baseline |
| raw+tracker | plus an `OrderStateTracker` | the tracker OCOB installs on every leaf (UP-1) |
| raw+listeners | plus a trade listener and a price-level listener | a listener alternative to level reads (UP-6) |
| leaf | 640 OCOB leaves, capture off | OCOB wrapper cost (status, price band, listener, tracker) |
| leaf+capture | plus armed capture, cleared and taken around every leaf call | DES-CORE section 8.3.1 capture cost (UP-10) |
| leaf+capture+L2 reads | plus `total_quantity_at_price` for each touched level after every op | the full DES-CORE path |

### 3.1 Batch, ns per step (median [p10, p90], 1,000,000 steps per round)

| Variant | Depth | ns/step | p10 | p90 |
|---|---|---|---|---|
| raw | 5 | 1000 | 996 | 1006 |
| raw | 10 | 1217 | 1212 | 1252 |
| raw | 20 | 1456 | 1455 | 1478 |
| raw+tracker | 10 | 1861 | 1807 | 1872 |
| raw+listeners | 10 | 1297 | 1293 | 1318 |
| leaf | 10 | 2053 | 2044 | 2061 |
| leaf+capture | 10 | 2073 | 2052 | 2101 |
| leaf+capture+L2 reads | 5 | 1832 | 1807 | 1835 |
| leaf+capture+L2 reads | 10 | 2116 | 2098 | 2128 |
| leaf+capture+L2 reads | 20 | 2367 | 2349 | 2383 |

### 3.2 Per-op latency, ns (HDR p50 / p99 / mean, timer included)

| Variant | Depth | Requote (cancel+add) | Size-down | Add | Cancel | IOC | Market/collar |
|---|---|---|---|---|---|---|---|
| raw | 5 | 1084 / 5919 / 1230 | 542 / 1042 / 584 | 583 / 5043 / 629 | 250 / 417 / 294 | 583 / 5083 / 650 | 416 / 5003 / 495 |
| raw | 10 | 1333 / 7587 / 1495 | 708 / 1375 / 756 | 667 / 6583 / 764 | 292 / 459 / 338 | 666 / 6583 / 753 | 459 / 6543 / 594 |
| raw | 20 | 1583 / 8839 / 1756 | 875 / 1500 / 941 | 792 / 7667 / 881 | 333 / 500 / 364 | 709 / 7627 / 847 | 542 / 7583 / 681 |
| raw+tracker | 10 | 2085 / 9007 / 2303 | 750 / 1416 / 823 | 1000 / 7459 / 1106 | 458 / 1500 / 542 | 1041 / 7503 / 1152 | 500 / 7127 / 644 |
| raw+listeners | 10 | 1375 / 7751 / 1573 | 709 / 1334 / 792 | 709 / 6711 / 803 | 333 / 500 / 371 | 792 / 6795 / 905 | 583 / 6667 / 695 |
| leaf | 10 | 2333 / 9255 / 2515 | 792 / 1417 / 853 | 1167 / 7627 / 1270 | 541 / 1625 / 617 | 1291 / 7791 / 1395 | 1292 / 7835 / 1435 |
| leaf+capture | 10 | 2335 / 9295 / 2522 | 792 / 1375 / 855 | 1208 / 7711 / 1283 | 541 / 1584 / 620 | 1333 / 7835 / 1436 | 1375 / 7875 / 1474 |
| leaf+capture+L2 reads | 5 | 2042 / 7795 / 2215 | 625 / 1209 / 707 | 1083 / 6503 / 1165 | 500 / 1667 / 600 | 1250 / 6667 / 1343 | 1292 / 6711 / 1379 |
| leaf+capture+L2 reads | 10 | 2375 / 9295 / 2562 | 833 / 1541 / 901 | 1209 / 7751 / 1327 | 542 / 1708 / 651 | 1375 / 7875 / 1485 | 1416 / 7959 / 1521 |
| leaf+capture+L2 reads | 20 | 2667 / 10335 / 2862 | 1041 / 1709 / 1077 | 1333 / 8583 / 1442 | 583 / 1750 / 687 | 1458 / 8791 / 1598 | 1500 / 8791 / 1638 |

Ops per round in the latency pass: 600,005 requotes, 149,784 size-downs,
100,173 adds (including refills), 99,591 cancels, 100,373 IOCs and 50,247
market or collar orders.

### 3.3 Findings

1. **The DES-CORE path costs about 2.56 us per requote** (mean, depth 10).
   A raw book costs about 1.50 us. That raw figure matches the section 14
   estimate of 1.5 us, taken from the 0.14.0 medians. The measured mix is
   2.12 us per step.
2. **Evidence for UP-1.** UP-1 (DES-CORE section 13) already asks OCOB to
   make leaf state tracking follow the leaf clock and to let it be
   disabled. This measurement adds its cost:
   - an `OrderStateTracker` on a raw book costs about +0.81 us per requote
     (2303 against 1495 ns), or 32 % of the leaf requote;
   - the whole leaf overhead is +1.02 us (2515 against 1495).

   This shows the order of magnitude, not the exact saving in OCOB. A
   leaf's tracker also carries OCOB's terminal-counter listener. The exact
   saving needs a leaf built without a tracker, which the public API cannot
   do today (`BookConfig` is `pub(crate)`, OCOB `book.rs:136,150`). It is
   to be measured once UP-1 lands.
3. **Armed trade capture costs nothing measurable** (requote +7 ns, IOC
   +41 ns, within noise). UP-10 is a correctness item, not a performance
   one.
4. **Level reads against listeners, with this instrumentation.**
   - The DES-CORE L2 reads add about 30 to 50 ns per op (leaf+capture+L2
     against leaf+capture).
   - The listener variant adds about +78 ns per requote and +152 ns per
     IOC on a raw book.
   - The two are not equivalent delta builders. The listener variant runs
     one atomic `fetch_add` per event; the reads variant runs one read per
     touched level plus one atomic.
   - So with this instrumentation the reads cost less, which is consistent
     with DES-CORE section 8.3. It does not prove that a full listener-based
     delta builder would be slower.
5. **Depth matters.** From 5 to 20 levels per side, the requote cost grows
   by about 29 % (2215 to 2862 ns) and the mix by about 29 % (1832 to 2367
   ns per step).
6. **Tails.**
   - Requote, add, IOC and market p99s are 5 to 10 us on every variant,
     raw included, so the tail comes from the engine's add path, not from
     OCOB.
   - Cancel and size-down tails stay below 1.8 us.
   - The tails do not affect AFAP throughput, but they bound latency in
     paced mode.

## 4. B2: scheduler

The queue is a `BinaryHeap` on `(t, class, sub, ins)` (DES-CORE section
2.1). The run uses the hold model:

- the queue holds `pending` events;
- each step pops the minimum and pushes one event later in time;
- increments mix market data and wakeups (1 us to 0.1 ms, 60 %), timers
  (1 ms to 1 s, 30 %) and GTD deadlines (1 s to 1 h, 10 %);
- classes mix 1 to 4, with class 2 sub-steps.

| Pending | ns/step | p10 | p90 | p50 | p99 |
|---|---|---|---|---|---|
| 1,000 | 35.1 | 35.0 | 35.2 | 41 | 42 |
| 10,000 | 50.5 | 50.2 | 51.1 | 42 | 84 |
| 100,000 | 72.0 | 71.7 | 72.2 | 42 | 166 |
| 1,000,000 | 144.5 | 143.7 | 150.5 | 166 | 333 |

One step is one pop plus one push. The scheduler is not a bottleneck: at
100,000 pending events it costs about 3 % of a requote.

## 5. B3: tape

Each synthetic input is followed by its outputs:

- the input mix is 70 % replace, 15 % new, 10 % cancel and 5 % fundamental
  update;
- the outputs are the accept, the L2 deltas and, for 10 % of new orders,
  a fill, a trade and two ledger postings;
- every record is in `xenc/1` and framed as
  `[len u32][kind u16][payload][crc32c u32]` (DES-CORE section 10.1).

The record shapes are representative, not the final schema.

**What "write" measures.** The writing modes call `write_all` on a file.
They therefore measure writes into the OS page cache. Nothing calls
`fsync`, so nothing here measures durability or crash safety. The files
are deleted after each round, once they have been read back and checked
(section 1).

| Mode | ns/input | p10 | p90 | Input bytes/input | Output bytes/input |
|---|---|---|---|---|---|
| encode+crc | 44.8 | 44.6 | 45.6 | 65.3 | 95.7 |
| encode+crc+BLAKE3, hash updated per input | 189.2 | 188.8 | 190.2 | 65.3 | 95.7 |
| encode+crc+BLAKE3, hash updated per 64 KiB | 116.1 | 115.5 | 116.5 | 65.3 | 95.7 |
| write inputs and outputs, page cache, no fsync (64 KiB chunks) | 134.8 | 134.0 | 135.6 | 65.3 | 95.7 |
| write inputs, hash outputs only, page cache, no fsync (64 KiB chunks) | 124.3 | 123.4 | 127.0 | 65.3 | 95.7 |

Hashes of the full run (seed 1482247764, 5,000,000 inputs), equal in every
hashing mode and every round:

- input tape: `11cd76e5ad16cd4ce45ffc3e5b261331096804e015ae7a7e48ba6c40ca634a73`;
- output tape: `8dd97a80615e22b7ca92823bbfe8c512c55ed5a2cdae2715266132503912bb94`.

**Findings.**

1. **Chunked hashing.** BLAKE3 updated once per small input costs about
   144 ns; staged in 64 KiB chunks it costs about 71 ns, with the same hash
   value.
2. **Proposal for DES-CORE section 10.1.** The tape writer stages frames
   in 64 KiB chunks before hashing and writing. Staging is a performance
   choice only: it is not a write-ahead or durability decision. To keep the
   current semantics, the proposal must also state:
   - **Append before apply.** Each input is appended to the staged chunk,
     with its sequence number, before the core applies it, so the logical
     order of the tape is unchanged.
   - **Flush and seal.** The chunk is flushed to the file and the running
     hashes are updated at every `index.xt` checkpoint (65,536 seqs), when
     the chunk is full, and at run end. The run end also seals the tape
     with the final hashes.
   - **Loss scope.** If a run is interrupted, at most the unflushed staged
     chunk is lost, plus whatever the OS page cache had not written unless
     the writer calls `fsync`. A replay then stops at the last complete
     frame. Whether to `fsync` at checkpoints is a separate decision, and
     it is not measured here.
3. **Tape cost per input** is about 0.12 to 0.13 us, about 5 % of a
   requote.
4. **Tape size** is about 161 bytes per input with outputs written, or 65
   bytes per input with outputs hashed only. At the R-FULL rate of section 6
   (13,000 inputs per simulated second), one simulated hour is about 7.5 GB
   with outputs, or 3.0 GB without.

## 6. Conditional estimate of N

This section is an estimate under a stated hypothesis, used as a target.
It is not a bound and does not close ADR 0007.

**Load per simulated second.** This uses the R-FULL load of DES-CORE
section 14:

- **Options MM.** It requotes both sides of the 640 series. That is 12,800
  requotes per simulated second if it requotes on every 100 ms fundamental
  step (regime A), 1,280 at the 1 s floor (regime B), and 256 at 5 s.
- **7 linear MMs** requoting both sides every 100 ms: 140.
- **50 noise traders** at about 1 order per second each: 50.
- **The arbitrageur:** about 10.
- **System inputs** (index, marks, fundamental): about 20 inputs per
  second. Their compute (marks for 647 instruments per second) is not
  measured here.

**Core cost per input**, from the measured parts:

| Part | Cost |
|---|---|
| book, requote on the DES-CORE path, depth 10 | 2.56 us |
| scheduler, about 3 steps per input at 100,000 pending | 0.22 us |
| tape, inputs written and outputs hashed | 0.12 us |
| **Total** | **about 2.9 us per input** |

**Ceiling of the measured parts only (B1 + B2 + B3).**

| Regime | Inputs per sim-s | Wall ms per sim-s | Ceiling, sim-s per wall-s |
|---|---|---|---|
| A: requote every 100 ms | about 13,000 | about 37.7 | about 26 |
| B: requote every 1 s | about 1,480 | about 4.3 | about 230 |
| C: requote every 5 s | about 460 | about 1.3 | about 750 |

**Hypothesis.** B1 to B3 do not measure:

- agent pricing (640 series per requote cycle);
- admission, including the collateral pre-trade check;
- ledger postings;
- market data delivery and fan-out to the replicas (DES-CORE sections 5.3
  and 5.5);
- marks and reference prices.

They also do not include the x86_64 Linux machine, which may be slower. The
estimate assumes that the unmeasured parts cost as much as the measured
ones, a factor of 2. This is a hypothesis, not a measured bound. If they
cost more, N goes down.

**Estimate.** The section 14 rule, applied under that hypothesis:
`N = 0.5 x ceiling / 2`, rounded down on the 1-2-5 series.

| Regime | Ceiling under the hypothesis | N |
|---|---|---|
| A | about 13 | **5** |
| B | about 115 | 50 |

**Proposal.**

- Take N = 5 (regime A) as the provisional target, recorded as a
  conditional estimate.
- N may go down after B4 and B5, after the x86_64 Linux run, or once
  pricing, admission, ledger and fan-out are measured. It may go up if
  they turn out cheaper.
- ADR 0007 and the vision section 8 criterion stay open until B4 runs on
  idle machines of both reference types.
- The 0.5 headroom of section 14 is kept in both rows.

## 7. To repeat on x86_64 Linux

1. **Run.** `make -C bench pre-push` and `make -C bench bench` on the
   reference x86_64 Linux host. Use the same toolchain (1.99.1, from
   `rust-toolchain.toml`) and the same `Cargo.lock`, on an idle machine
   with the CPU governor set to `performance`. Pin the run with
   `taskset -c <core>` and record the core.
2. **Check portability first.** `pre-push` includes the pinned `--quick`
   hashes (section 1); a failure there voids the comparison until it is
   fixed. The full run must also print the section 5 hashes.
3. **Record the system** as section 2 does: CPU model, cores, RAM, kernel,
   governor, load before and after, wall time. Store the raw output as
   `bench/results/x86_64-linux-<host>-<date>.md`.
4. **Compare.** Compare every table, and take N from the slower machine
   (section 14 rule). Linux timers have ns resolution, so its per-op p50s
   will not show the 41.7 ns quantisation of section 2.
5. **Explain differences above 30 %** between machines for the same
   variant, in the ADR. Memory latency on the tracker and the `SkipMap`
   paths is the likely cause.
6. **Repeat the aarch64 macOS run on an idle machine** before ADR 0007
   (section 2 caveats).

## 8. Proposed follow-ups

- **UP-1 (existing).** Section 3.3 finding 2 is evidence for it. Once it
  lands, add a "leaf without tracker" variant to B1 and measure the exact
  saving.
- **DES-CORE section 10.1.** Staging of tape frames in 64 KiB chunks, with
  the append, flush, seal and loss-scope rules of section 5 finding 2.
- **B4 and B5** (end to end) in a follow-up MR, on top of the M2 core. They
  replace the hypothesis of section 6 with measurements.

## 9. XM2-19: finding 2 measured, and the B5 baseline

Measured on 2026-11-06 on an Apple M5 Max, macOS, rustc 1.99.1, release with
fat LTO. The host was shared, with a load average of 5 to 12, so absolute
figures carry that noise; the comparisons are within one run. Raw output:
`bench/results/aarch64-macos-m5max-2026-11-06-b1.md`.

### 9.1 Finding 2, exact (UP-1)

OCOB 0.14.1 and later let a leaf run with state tracking off
(`set_state_tracking(false)`, UP-1). B1 now has the variant `leaf, tracking
off`, depth 10, 3 rounds:

| Variant | ns per step (median) | requote mean, ns |
|---|---|---|
| leaf | 2858 | 3416 |
| leaf, tracking off | 1973 | 2388 |
| raw | 1769 | 2118 |

Tracking off saves 885 ns per step (31 %) and 1028 ns per requote (30 %).
The rest of the leaf overhead over a raw book is about 204 ns per step. The
section 3.3 estimate (+0.81 us of tracker, +1.02 us of leaf overhead per
requote) was the right order: the exact saving is about 1.03 us per
requote. The Xynthex core builds its leaves with tracking off.

### 9.2 B5, the X-M2 regression baseline

B5 is the short R-M2 of plan section 6 (`Rm2Config::short(7)`):
- instruments: spot, perp, a five-strike chain and the dated future on its
  expiry;
- agents: the market maker, the arbitrageur and the noise trader;
- timing: a 100 ms fundamental, 16 simulated minutes, funding every 10
  minutes and the expiry at 15 minutes.

`cargo run --release -p xynthex-scenarios --example b5 -- 5`:

| Figure | Value |
|---|---|
| inputs | 26,313 |
| wall, median of 5 (min, max) | 1.345 s (1.342, 1.350) |
| simulated seconds per wall second, N | 714 |
| inputs per wall second | about 19,600 |

These figures were taken before the market maker's ask-led requote fix.
That fix moves the run to 26,340 inputs. A rerun of the fixed head on a
host with load average about 18 gave a minimum of 1.52 s and a median
between 2.1 and 3.0 s. On that host the rerun cannot tell noise from a
regression; it is not conclusive until the baseline is taken again on a
quiet host.

This is the X-M2 regression baseline. It is not part of the gate. A later
change that lowers N on the same machine and configuration is a regression
to explain. The x86_64 Linux figures are still to be taken (section 7;
deferred to X-M3, see 9.3).

### 9.3 B5 after the tape work, and what is deferred

Measured on 2026-11-09 on the same Apple M5 Max, at `0b6c51a`, after the run
files, the journal and the stable output encoding. The host was loaded (load
average 5 to 7.5), by the owner's decision not to wait for a quiet one, so
this is an indication and not a clean baseline.

`--example b5`, five invocations of 5 rounds each:

| Figure | Before (9.2) | After |
|---|---|---|
| inputs | 26,313 | 26,340 |
| wall, median of the five medians (range) | 1.345 s | 1.368 s (1.357, 1.386) |
| simulated seconds per wall second, N | 714 | 702 |

The wall time is about 1.7 % higher than in 9.2. This comparison changes the
input set (the requote fix), the code and the host load together, so it does
not isolate the cost of the zero-sum check, the journal or the encoding. A
quiet-host measurement remains desirable. The x86_64 Linux figures of section
7 are deferred to X-M3.

## 10. XM3-02: x86_64 Linux, and B5 on the reachable hosts

Measured on 2026-11-10 at `b22d92f` (the CI commit of this slice, on main `0315b90` after XM3-06), toolchain 1.99.1
on both targets, release builds as in section 1. Raw output:
`bench/results/x86_64-linux-linux-alt-2026-11-10.md` and
`bench/results/aarch64-macos-m4max-2026-11-10.md`.

### 10.1 Machines

| Item | x86_64 Linux | aarch64 macOS |
|---|---|---|
| Host | `linux-alt`, the CI runner of the `local` tag, through the manual job `bench:linux-x86_64` (job 26600) | `m4-host`, the CI runner of the `macos-arm64` tag |
| CPU | AMD EPYC 9645, 12 vCPUs of a KVM guest (one thread per core) | Apple M4 Max, 16 cores (12 performance + 4 efficiency) |
| RAM | 31 GiB | 64 GiB |
| OS | Ubuntu, Linux 6.8.0-147 | macOS 27.2 (Darwin 27.2.0) |
| Governor | not exposed in the guest | not applicable |
| Pinning | `taskset -c 2`, in the `rust:1.99.1` container | none (macOS) |
| Load before / after | 0.22 / 1.09 (1 min), 24 containers running on the host | 5.0 to 8.6 / 3.2 to 5.9 (1 min); no CI job, `audiomxd` about 1 core and `configd` about 0.4 throughout |
| Wall time | 1488 s for pre-push, the full run and B5 | 358 s for pre-push and the full run; 42 s for B5 |

Neither host meets section 7 in full. The x86_64 host is a virtual
machine, not a dedicated reference host: the governor is not visible and
the 24 containers on it were idle by load average but not stopped. The
aarch64 host had no CI job and no benchmark running, but two system daemons
used about 1.5 cores the whole time, so it is not idle either. Section 7
step 6 (an idle aarch64 rerun) is therefore not done.

### 10.2 Portability

`make -C bench pre-push` passed on both targets (18 tests, the pinned
`--quick` hashes of section 1 among them), and the full run printed the
same tape hashes on both: input
`11cd76e5ad16cd4ce45ffc3e5b261331096804e015ae7a7e48ba6c40ca634a73`, output
`8dd97a80615e22b7ca92823bbfe8c512c55ed5a2cdae2715266132503912bb94`. No
book errors on either. The load generator and `xenc` are portable.

### 10.3 Comparison (batch medians; ratio x86_64 / aarch64)

| Bench | Variant | aarch64 | x86_64 | Ratio |
|---|---|---|---|---|
| B1 ns/step | raw, depth 10 | 1642 | 6958 | 4.24 |
| B1 ns/step | raw+tracker, 10 | 2367 | 10020 | 4.23 |
| B1 ns/step | leaf, 10 | 2590 | 11222 | 4.33 |
| B1 ns/step | leaf, tracking off, 10 | 1780 | 7363 | 4.14 |
| B1 ns/step | leaf+capture+L2 reads, 10 | 2673 | 11252 | 4.21 |
| B2 ns/step | 1,000 pending | 42.1 | 52.4 | 1.24 |
| B2 ns/step | 100,000 pending | 89.7 | 132.7 | 1.48 |
| B2 ns/step | 1,000,000 pending | 191.6 | 693.8 | 3.62 |
| B3 ns/input | encode+crc | 52.7 | 79.4 | 1.51 |
| B3 ns/input | encode+crc+blake3 per input | 229.4 | 360.4 | 1.57 |
| B3 ns/input | encode+crc+blake3 per 64 KiB | 146.3 | 128.7 | 0.88 |
| B3 ns/input | write inputs+outputs | 160.1 | 178.8 | 1.12 |
| B5 wall s | R-M2 short, median of 5 | 1.680 | 2.559 | 1.52 |

Every B1 row is 4.0 to 4.7 times slower on x86_64. B2 at one million
pending is 3.6 times slower, B2 at 100,000 pending 1.5 times and B3 with a
hash per input 1.6 times; these and B3 encode+crc also exceed the 30 % of
section 7 step 5. B1 and the large B2 heap are the memory-bound paths
(`SkipMap` levels and the tracker, a heap far beyond L2), which section 7
names as the likely cause; a virtual machine adds second-level address
translation on every miss. That is a hypothesis these runs cannot
confirm: there is no bare-metal x86_64 run to separate the guest from the
CPU. ADR 0007 must record the explanation it adopts (step 5).

B5, the end-to-end run, is only 1.5 times slower: B1 is a book-only loop
of one million steps, while B5 spends most of its time in the core, the
agents and the tape, where the hosts differ less. N for ADR 0007 comes
from B4 on the slower machine (section 6, CORE 14), not from B1.

### 10.4 B5 baselines

`--example b5 -- 5`, `Rm2Config::short(7)`, 26,340 inputs, 960 simulated
seconds:

| Host | Wall, median of 5 (min, max) | N | Inputs per wall second |
|---|---|---|---|
| aarch64, M4 Max, five invocations | 1.680 to 1.689 s (1.662, 1.697) | 568 to 572 | about 15,650 |
| x86_64, EPYC 9645 guest, one invocation, pinned | 2.559 s (2.488, 2.668) | 375 | about 10,300 |

These replace the indication of 9.3 as the regression baseline, one per
machine and configuration. They are not comparable with 9.2 and 9.3,
which ran on an Apple M5 Max; a later change is a regression when it
lowers N on the same host. The M4 figures are tight (the five medians lie
within 0.7 %) despite the daemon load.

### 10.5 The M4 Max against section 2

On the same M4 Max, B1 is 26 % to 35 % slower than on 2026-11-01 (raw,
depth 10: 1642 against 1217 ns/step; leaf: 2590 against 2053), B2 is 20 %
to 33 % slower and B3 14 % to 21 % slower. Three things changed together:
the harness dependencies (`bench/Cargo.lock` now has orderbook-rs 0.15.4
and option-chain-orderbook 0.15.0, against 0.15.0 and 0.14.0 in section
1), the host load (about 1.5 cores of system daemons, against a load of
about 2.5 of other sessions on 2026-11-01) and the macOS version (27.2
against 27.0.1). These runs do not separate them. Before ADR 0007, the
aarch64 run should be repeated with the daemons quiet, and the dependency
change measured on its own.

### 10.6 What is still missing

- **A reference x86_64 host.** Section 7 asks for an idle machine with the
  governor at `performance`. The only x86_64 host reachable without new
  hosts or runners is the KVM guest above. A bare-metal x86_64 Linux host
  (or a guest with a dedicated, pinned vCPU and a visible governor), with
  the other containers stopped, is needed for figures that ADR 0007 can
  rely on.
- **An idle aarch64 run** (section 7 step 6): the M4 Max with the system
  daemons quiet.

## 11. XM3-18: B4 on the shortened R-FULL, provisional

Measured on 2026-11-11 on the Apple M4 Max (`m4-host`, section 10.1),
with the system daemons of section 10.1 running (load 3 to 10). Shortened
runs of R-FULL (CORE 14 "R-FULL as built"), no warm-up, release build.
Raw output: `bench/results/aarch64-macos-m4max-2026-11-11-b4-provisional.md`.
These figures are provisional: the measurement of CORE 14 (5 rounds of
one measured hour after 5 minutes of warm-up, on idle reference hosts) is
XM3-19, after the remedy of XM3-18b.

| Run | Simulated | N (sim-s per wall-s) | Inputs/s | Outputs/s | Peak RSS |
|---|---|---|---|---|---|
| B4, 3 rounds | 60 s | 0.416 (0.415, 0.416) | about 505 | about 1,920 | 55 MiB |
| B4, 1 round | 300 s | 0.441 | 541 | 2,054 | 68 MiB |
| requote 5 s | 60 s | 1.385 | 494 | 2,826 | 53 MiB |
| requote 100 ms | 60 s | 0.393 | 477 | 1,813 | 54 MiB |
| 2 options makers | 60 s | 0.199 | 468 | 1,647 | 68 MiB |
| 4 options makers | 60 s | 0.098 | 454 | 1,525 | 86 MiB |
| 4 feeds | 60 s | 0.393 | 477 | 1,812 | 56 MiB |
| 16 feeds | 60 s | 0.392 | 476 | 1,808 | 63 MiB |
| 10 latency agents | 60 s | 0.392 | 476 | 1,810 | 61 MiB |
| 50 latency agents | 60 s | 0.389 | 472 | 1,793 | 82 MiB |

Per simulated minute of B4: 7,245 accepted orders, 60 rejections
(reported apart), 6,024 fills, no fill at the options maker's floor price,
3,067 noise orders with none late, 61 requotes of every series, and about
382 kB of tape per simulated second (inputs and hashed outputs with the
journal). Replay equals live on the shortened run (`tests/rfull.rs`).

**B4 is below 1.** CORE 14 then asks for the bottleneck and the remedy.

- **Bottleneck.** A 10 s profile (`sample`) of the B4 run puts about 88 %
  of the time in pre-trade admission: `risk::Gate::check`, then
  `Ledger::collateral_view` and `Ledger::pre_trade`, both through
  `margins`, `Exact::product` and the 768-bit multiply of `xynthex-types`.
  Each admission recomputes the account's margin over every position and
  every resting risk-increasing order, in exact wide arithmetic. The
  options maker rests about 1,280 quotes and replaces all of them every
  second, so each of its 1,280 orders a second pays for 1,280
  reservations: the cost is quadratic in the quotes of one account. The
  sweeps agree: the run slows in proportion to the number of options
  makers, speeds up 3.3 times when they requote every 5 s, and barely
  moves with the feeds and the latency agents (replicas cost under 7 %).
- **Remedy.** XM3-18b: the ledger keeps the reservation and margin terms
  per account and instrument up to date as orders and marks change, so an
  admission recomputes only the instrument it touches, with the same exact
  results. B4 is then measured again before ADR 0007 (XM3-19).
- **The requote sweep.** The options maker requotes on a fundamental move
  and on its interval, but it reads both when a step's marks reach it,
  once per mark interval (1 s). So an interval below 1 s (the 100 ms row)
  requotes as often as 1 s does; the sweep's 100 ms point needs a shorter
  mark interval or a timer of its own in the maker (XM3-16), which this
  slice does not change.
- **Not swept.** The resting depth: the makers quote one level a side.

## 12. XM3-18b: the admission remedy

The remedy keeps every admission result bit for bit and stops repeating
the exact arithmetic behind it. `Ledger` now memoises the pure terms that
admission and the collateral view recompute for each order: the fill
cash of an order (instrument, price, size), its maximum fee (with the
index), a position's value (with the price) and a position's margin (with
its mark, the index and the margin rates). Each is a pure function of its
key, since a listed instrument's spec and fee schedule never change, so a
memoised value is the value the full computation returns. The memo is not
part of the ledger's state: a clone starts empty, two memos compare
equal, and a table past 65,536 entries is emptied. Admission also copies
only the account's own orders, not the whole order table.

Checks: every golden and tape hash is unchanged (`make ci` on both
targets), and a property test compares a warm ledger with a cold clone
over random fills, marks, indices and resting orders (`tests/ledger.rs`,
`memoised_admission_equals_the_full_recomputation`).

B4, the same shortened run as section 11 (60 s, 3 rounds, M4 Max, load 6
to 10), raw output in
`bench/results/aarch64-macos-m4max-2026-11-11-b4-provisional.md`:

| | Before (section 11) | After |
|---|---|---|
| N, median (p10, p90) | 0.416 (0.415, 0.416) | 1.700 (1.699, 1.700) |
| inputs per wall second | about 505 | about 2,070 |
| accepted, rejected, fills per simulated minute | 7,245, 60, 6,024 | the same |

So B4 is above 1 on the shortened run, about 4.1 times the figure before.
The admission loop is still linear in the account's resting orders (a
memo lookup per order), and a new profile puts the next costs in that
loop, in `Decimal` comparisons of the memo keys and in the arbitrageur's
own exact arithmetic. Aggregates kept per account and instrument would
make admission constant in the resting orders; they are a further step,
not needed to pass 1, and their gain is to be weighed in XM3-19 against
the full B4 on both machines.

## 13. XM3-19: B4 on both reference machines

The CORE 14 measurement of B4 and its sweeps, on `linux-ref` (x86_64,
bare metal, pinned to a P core) and `m4-host` (aarch64), is in ADR 0007
with its raw output under `bench/results/` (`*-2026-11-11-b4.md`,
`aarch64-macos-m4max-2026-11-11-diagnose.md`). In short: full B4 0.682
on x86_64 and 1.561 on the M4, identical tape hashes on both, admission
still the bottleneck, and neither host idle (ADR 0007 records the load
per round).

**Section 10.5, the M4 slowdown.** The manual job `bench:m4-diagnose`
ran B1 with the harness and lock file of 2026-11-01 (`a1cd8e0`,
orderbook-rs 0.15.0, option-chain-orderbook 0.14.0) and with the current
ones (0.15.4, 0.15.0), alternating, two passes each, in one job:

| B1 ns/step, depth 10 | 2026-11-01 | 2026-11-10 | old, 11-11 | new, 11-11 |
|---|---|---|---|---|
| raw | 1217 | 1642 | 1202, 1210 | 1209, 1223 |
| leaf | 2053 | 2590 | 1997, 2009 | 1959, 2963 |

The old and new harnesses agree, and both agree with 2026-11-01. The
2026-11-10 figures do not reproduce, so the dependency change is not the
cause. The cause of the 2026-11-10 figures is not identified; they are
consistent with host state (`audiomxd` then held about 1.07 cores
against 0.78 now, and a macOS virtual machine takes up to 2.06 cores in
bursts; the 2963 above is one such burst, its p90 3708).
The runner does not add to it: one job at a time (`concurrent = 1`,
shell executor), the job shell at normal priority (pri 31, nice 0).
Nothing on the runner was
changed. Section 7 step 6 (an idle aarch64 run) stays open.
