# X-M5 plan: RL environment, scenarios, metrics and the registry

Status: for review, 2026-11-14 (main at 7d2215eb, after X-M3 and X-M4
closed).
It is built from vision sections 3, 4.2, 4.3, 6 and 7,
`docs/design/core-sequencer.md` (CORE), `docs/design/economics.md`
(ECON), `docs/design/inventory/tessera-rl.md` (INV-TR),
`docs/design/backlog-crosswalk.md` (crosswalk), ADRs 0006, 0010, 0011,
0012 and 0013, the X-M2 plan (`docs/plan/x-m2.md`), and ADR 0016
(`docs/adr/0016-rl-environment.md`, proposed), which is the draft of
XM5-02.
Milestones use the prefixes of ADR 0013: `X-` for Xynthex and `BL-` for
the sibling-crate backlog.

X-M5 builds on X-M3 (full instrument set, lifecycle, liquidation,
margin) and X-M4 (gateway, paced real time, frontend), both closed on
main. Section 3.6 records what each slice needs from them.

The design documents leave several things X-M5 needs unspecified. This
plan does not fill them in. Each one is a design slice (section 3.1) that
merges first, and a decision in section 7, whose status 7.1 records.

## 1. Scope

From vision section 7: "tessera-rl environment, scenarios, metrics,
experiment registry". Exit criteria: "an RL agent trains in lockstep
mode; a scenario run is reproduced from the registry".

### 1.1 Built in X-M5

| Area | Source | Content |
|---|---|---|
| Lockstep clock mode | vision 4.3; CORE 4.2, 5.6, 7.3; X-M2 plan 1.2 | controlled agents, `run_until_decision` and `submit` in the driver, the `External` tier for lockstep controllers, the manifest clock mode `Lockstep` |
| RL environment | vision 3, 5; ADR 0011; CORE 4.2; INV-TR 7, 9 | the Xynthex environment over the lockstep seam, multi-agent capable, with the observation, action and reward space specification of market-maker-rs M4-01 (market-maker-rs#99, closed), made usable from outside the market-maker-rs kernel by XM5-02b |
| Training evidence | vision 7 (X-M5 exit); CORE 11 item 1 | one declared baseline, one training run in lockstep, a declared learning criterion (section 6.1) |
| Scenario library | vision 6; CORE 6.2 (`SCENARIO` domain), 9 item 2 | jump crash, vol spike, funding squeeze, expiry pinning, liquidity withdrawal, each a golden scenario |
| Standard metrics | vision 6; ADR 0010 (X9); ECON 10.3; X-M2 plan 6.1 | PnL decomposition (spread, inventory, hedge, funding), adverse selection, fill ratio, market efficiency (parity deviation) |
| Canonical scenario config and run identity | CORE 7.1, 10.2, 10.3 | an `xenc` configuration block in the manifest, the scenario hash, `RunId` and `ExecutionId`, `xynthex replay` for any scenario, `xynthex resim` |
| Experiment registry | vision 6; CORE 7.1, 10.2 (dirty flag), 11 | config, tapes, results and hashes stored together; add, verify and reproduce commands |

What exists today (main after X-M3 and X-M4), so the slices describe
real deltas:

- **Clock modes.** The driver runs AFAP (`scheduler/run.rs`) and paced
  real time (`scheduler/paced.rs`, XM4), with the ingress queue of CORE
  7.3 (`scheduler/ingress.rs`), declared external feeds
  (`external.rs`) and the feed hub (`scheduler/hub.rs`), all under
  `crates/xynthex-driver/src/`. There is no lockstep mode: no controlled
  agent, no `run_until_decision`, no lockstep `submit(actions)`
  (`AgentApi::submit` exists for in-process agents,
  `crates/xynthex-driver/src/agent.rs:178`). The manifest encodes
  `ClockMode::{Afap, Lockstep, Paced}` and `Tier::External`
  (`crates/xynthex-tape/src/manifest.rs`).
- **Manifest and run files.** The configuration blocks
  (`initial_config`, `agents`, `fundamental`) are opaque `Block`s of
  `xenc` records (`manifest.rs`). `crates/xynthex-scenarios/src/run_files.rs`
  writes and replays run directories for R-M2 (`write_run`,
  `replay_run_dir`) and for R-FULL and R-M3 (`write_rfull_run`,
  `write_rfull_run_paced`, `replay_rfull_dir`). The blocks are specific
  to those scenarios; there is no general canonical scenario
  configuration and no scenario hash.
- **Replay and serve.** `xynthex replay <run-dir>` dispatches on the
  manifest's blocks, and `xynthex serve <config.json>` runs R-FULL in
  paced mode with the gateway (`crates/xynthex-scenarios/src/bin/xynthex.rs`,
  `src/serve.rs`). The tape library implements `--allow-core-drift`
  (`crates/xynthex-tape/src/compat.rs:151`, `reader.rs:259`), but the
  CLI has no such flag, and there is no `xynthex resim` command;
  `xynthex_tape::compat::check_resim` exists and the X-M4 tests use it
  to show that `resim` refuses an `External` run
  (`crates/xynthex-scenarios/tests/sessions.rs`).
- **Run identity.** `run_id` is free text: `rm2-<seed>` or
  `<name>-<seed>` (`run_files.rs`), not the UUIDv5 of CORE 7.1. `serve`
  builds an execution label `<run_id>-<start>` for its own use
  (`serve.rs`); there is no `RunId` or `ExecutionId` type.
  `crates/xynthex-types/src/ids.rs:3-4` places both in the manifest and
  the driver, not in `xynthex-types`.
- **Metrics.** The only metric code is the parity gate of the X-M2 plan
  6.1 (`crates/xynthex-scenarios/src/gate.rs`) and the feed observer
  checks of XM4-20 (`src/observe.rs`).
- **Kernels.** The fundamental is GBM with jumps at a constant `sigma`
  and a constant jump rate (`crates/xynthex-kernels/src/fundamental.rs`);
  there is no regime or schedule.

XM3-01 closed the typed configuration block and replay from the manifest
alone. XM5-06 keeps the general canonical configuration, the scenario
hash, `RunId` and `ExecutionId`; XM5-07 keeps `xynthex resim` and the
replay of the library scenarios.

### 1.2 Not in X-M5

- **RL algorithms as a product.** tessera-rl ships no learning algorithm
  in Rust (INV-TR 3). X-M5 needs one trainer as gate evidence only
  (decision D5).
- **The single-agent environment** over the market-maker-rs backtester
  (market-maker-rs#83). It is the other environment of ADR 0011.
- **The BL-M4 and BL-M5 research issues** (crosswalk 2.5 and 2.6:
  market-maker-rs#100 to #114, arbitrage-rs#5 and #6). They consume
  X-M5; they are not part of it.
- **Checkpoints and state snapshots of the venue.** tessera-rl snapshot,
  restore and fork need a fixed-size plain-data state (INV-TR 7), which
  the core is not. Whether any of it is in scope is decision D3.
- **Excluded from v1:** inverse contracts, real L3 data, cross-venue legs
  and delivery (ADR 0012); multiple underlyings and real connectivity
  (vision 9).
- **Feedback from order flow to the fundamental** as a library default.
  A scenario that enables it declares it (ADR 0006).

## 2. Repository layout changes

Four new crates and three extended ones (decision D12).

| Crate | Change | Rules |
|---|---|---|
| `xynthex-driver` | new module `lockstep`: controlled agents, `run_until_decision`, `submit` (CORE 4.2) | driver rules (CORE 2.4); a lockstep run adds no thread and no wall clock read |
| `xynthex-tape` | manifest blocks for the scenario, the controlled agents and the training run, through the existing opaque `Block` | core rules; a schema change bumps the config schema version of the core fingerprint (CORE 10.2) |
| `xynthex-scenarios` | the scenario library and its goldens; the canonical configuration block of DES-SCEN replaces the scenario specific R-M2, R-FULL and R-M3 blocks (debug text is already refused, `run_files.rs:224`); the `xynthex` binary moves out to `xynthex-cli` in XM5-07 | test only once the binary has moved; every library scenario states its run tier |
| `xynthex-rl` (new) | the environment: spaces, observation, reward, the binding to tessera-rl chosen in D3 | outside the core set; recorded in the manifest as an agent crate (CORE 10.2); never called during replay (CORE 10.3 step 5) |
| `xynthex-metrics` (new) | the adapter from the journal and the output tape to the shared metric module (ADR 0010); results files | agent crate bans (`docs/ci.md`): exact `Decimal`, no `std` transcendental, no `HashMap`, so a results hash is equal on both targets |
| `xynthex-registry` (new) | the registry store and the `add`, `verify` and `reproduce` commands | wall time and `ExecutionId` only in `diag/` or in fields that enter no hash (CORE 7.1, 10.1); refuses a dirty build (CORE 10.2) |
| `xynthex-cli` (new) | the `xynthex` binary (`replay`, `serve`, `resim`, `registry`), moved from `xynthex-scenarios/src/bin/xynthex.rs`; created by XM5-07 | depends on `xynthex-scenarios`, `xynthex-registry` and `xynthex-rl`; none of them depends on it, so there is no cycle |

Rules that hold for all of them:

- Metrics are computed after the run, from the tape. No metric code runs
  inside the dispatch loop, so adding a metric never changes a tape hash
  (the observer neutrality of CORE 9 item 6, extended to analytics).
- Xynthex defines no metric formula of its own (ADR 0010).
  `xynthex-metrics` holds sampling and mapping only.
- No X-M5 crate enters the core set or the core fingerprint.

## 3. Slices

Every slice is one MR with the consensus of the reviewers the owner
names, signed commits and `make pre-push` clean. Sizes: **S** is one
component and its focused fixtures; **M** is one bounded vertical
slice. IMP-01 owns the runtime spine and IMP-02 the numbers, money
and agents spine. Design owners as the coordinator assigned them
(2026-11-14): IMP-01 takes XM5-01 and XM5-04; IMP-02 takes XM5-03,
XM5-05 and the consensus on ADR 0016 (XM5-02).

### 3.1 Design (merges first)

Each design slice is a document under `docs/design/` or an ADR, with
consensus. It closes the decisions named, cites its sources, and amends
CORE or ECON in the same MR where it changes them.

| Id | Size | Owner | Slice | Depends on | Acceptance |
|---|---|---|---|---|---|
| XM5-01 | S | IMP-01 | DES-LOCK: the lockstep step protocol | none | closes D1 and D2. States: how a controlled agent's actions become core inputs, reconciling CORE 4.2 (the section 5.4 path) with CORE 7.3 (the ingress queue); the batch of controlled agents with an event at one `t`; episode, reset and termination; what the manifest records; that the run tier is `External` (CORE 5.6) |
| XM5-02 | S | IMP-02 | DES-ENV: bring ADR 0016 (ADR-ENV below) to consensus and accept it | 01 | **done**: ADR 0016 accepted (!156). Closes D3 to D8. ADR 0016 already states: the binding, D3 (b) restricted, after the feasibility check of its section 2; the mapping of the M4-01 spaces (ADR 0011) to `f32` and discrete heads (INV-TR 7); the reward, derived from the ledger (ECON 10; crosswalk row #99); the Python scope (N-TR3); the trainer; the learning criterion of section 6.1 with every parameter named; what market-maker-rs must release (its section 10, slice XM5-02b). Acceptance applies its plan amendments (section 7) and revises ADR 0016 section 2 to `tessera-rl-core` 0.2: the five types are byte identical to 0.1.0, and 0.2.0 adds the inventory 0.3 dependency |
| XM5-03 | S | IMP-02 | DES-METRICS: the definition of every standard metric | none | closes D9. For each metric of vision 6, the items of section 6.3 (inputs, sampling, eligibility, units, rounding), at the precision of the X-M2 plan 6.1, and which module is its home (ADR 0010) |
| XM5-04 | S | IMP-01 | DES-SCEN: the scenario library | none | closes D10. For each of the five scenarios of vision 6: the mechanism, every parameter, the instruments and agents, the run tier, the stop condition, and an occurrence condition (section 6.2). Defines the canonical scenario configuration and the scenario hash of CORE 7.1 |
| XM5-05 | S | IMP-02 | DES-REG: the registry layout and identity | none | closes D11. States: the layout on disk, what an entry contains (vision 6: config, tapes, results, hashes), the entry identity, how `RunId` and `ExecutionId` index it (CORE 7.1), where the evaluation role and the policy hash are recorded (in a hashed manifest block or in an index; D11), where large tapes live, and the reproduce procedure by tier (CORE 11) |

### 3.2 Runtime

| Id | Size | Owner | Slice | Depends on | Acceptance |
|---|---|---|---|---|---|
| XM5-06 | M | IMP-01 | Canonical scenario configuration in the manifest, the scenario hash, `RunId`, `ExecutionId` | 04, XM3-01 | on top of XM3-01, which delivers the typed config block and replay from the manifest alone: the block is the canonical scenario configuration of DES-SCEN, and the scenario hash is computed over it; `RunId` is UUIDv5(root namespace, scenario hash, run seed) and equal for a re-simulation (CORE 7.1); `ExecutionId` is in `diag/` and enters no hash; the R-M2 goldens keep their tape hashes |
| XM5-07 | M | IMP-01 | `xynthex replay` for any scenario, and `xynthex resim`; creates `xynthex-cli` and moves the `xynthex` binary there | 06 | the binary builds from `xynthex-cli` and `xynthex-scenarios` has no binary; CORE 10.3 steps 1 to 5 for every library scenario; `resim` compares `input_hash` and `output_hash`, requires equal agent crate versions and checksums, and refuses a tier the platform does not allow (CORE 10.3, 11 item 2); a refusal test per tier |
| XM5-08 | M | IMP-01 | Lockstep mode in the driver | 01 | CORE 4.2 as fixed by DES-LOCK; tests with a scripted controller: (a) the input tape replays under AFAP to the recorded output hash (CORE 9 item 4, 11 item 1); (b) a controller that returns the decisions of an in-process agent gives the input and output hashes of the in-process run, if D1 keeps the section 5.4 path; (c) a controlled agent that never submits leaves both hashes unchanged (CORE 9 item 6); (d) the manifest records `Lockstep` and `External`. That `resim` refuses such a run is checked in XM5-09 |
| XM5-09 | M | IMP-01 | `xynthex-registry`: store, `add`, `verify`, `reproduce` | 05, 06, 07, 08 | DES-REG; `add` refuses a dirty build (CORE 10.2), an unsealed run and a non-conforming replay (CORE 10.3 step 1); `verify` detects one flipped byte in any stored file; `reproduce` replays every entry and re-simulates the entries whose tier allows it (CORE 11); a lockstep entry (XM5-08) is replayed and its `resim` is refused |
| XM5-09b | M | IMP-01 | `xynthex-registry`: `add-training`, training records, `retire`, and the gate list checks of the scenario hash and the training line | 09, 13 | DES-REG 4.2, 4.5, 7 and 8; the tests of DES-REG 10.1 marked XM5-09b; `add` writes `results.xr` with `xynthex-metrics` (XM5-13) from the run directory in place of the provisional file (DES-REG 3.3, DES-METRICS 9.1); until it merges, `verify` refuses a `training/` directory and any `retired.txt` line, and `--gate` refuses a training line. Note: XM5-09 `add` runs the whole `verify` before each add, so adding N episodes costs N² entry checks; this slice limits that pre-check to the structural checks and the indexes |
| XM5-10 | M | IMP-01 | Library scenarios driven by the fundamental: jump crash, vol spike | 04, 06 | DES-SCEN; each is a golden with stored input and output hashes on both CI targets (CORE 9 items 2 to 4); the occurrence condition of section 6.2 holds; ADR 0006 mode recorded. Any kernel change is in `xynthex-kernels` with a golden test on both targets (CORE 2.4 rule 5) |
| XM5-11 | M | IMP-02 | Library scenarios driven by flow and agents: funding squeeze, expiry pinning, liquidity withdrawal | 04, 06, the kernel MR of 10 | as XM5-10; funding figures follow ECON 15 and settlement follows ECON 9 and ADR 0002; every scenario agent states its tier (CORE 5.6) and draws only from its own stream (CORE 6.2) |

### 3.3 Numbers, money and agents

| Id | Size | Owner | Slice | Depends on | Acceptance |
|---|---|---|---|---|---|
| XM5-02b | M | IMP-02 | The market-maker-rs change for the spaces (ADR 0016 section 10): an `RlSpec` built from a profile without the kernel; public pure feature, normalisation and action decoding functions over plain inputs; the profile with an instrument index head; a venue mark variant of `RewardMark`; published fixtures; released. The reward stays in `xynthex-rl` | 02; none in Xynthex | a PR in market-maker-rs under market-maker-rs#326 (#99 is closed; owner authorized). It is the longest upstream lead of X-M5 |
| XM5-12 | M | IMP-02 | The delta XM5-03 sizes over market-maker-rs 0.7 `backtest::evaluation` (#92): today it holds linear spot attribution; perps, options and fill ratio look like the gap | 03; none in Xynthex | a PR in market-maker-rs under market-maker-rs#327, separate from market-maker-rs#326 (ADR 0010 consequence 2); exact `Decimal`, no `std` transcendental, no `HashMap` iteration (X-M2 plan section 5 rule); one fixture per metric with hand-computed values, as fixture E of the X-M2 plan 3.6 |
| XM5-13 | M | IMP-02 | `xynthex-metrics`: the adapter and the results file | 06, 12, the market-maker-rs release with XM5-12 | every metric is computed from the journal, the output tape and the input tape alone (ECON 10.3; DES-METRICS 8); the results file is `xenc` with a BLAKE3 hash, equal on both targets; the PnL components reconcile to the ledger as DES-METRICS states; the X-M2 parity figures of `gate.rs` are reproduced unchanged on R-M2 short |
| XM5-14 | M | IMP-02 | `xynthex-rl`: the environment over the lockstep seam | 02, 02b, 08, `tessera-rl-core` 0.2 (section 4), the market-maker-rs release with XM5-02b | ADR-ENV; pins `tessera-rl-core` 0.2; spaces equal to the M4-01 specification (ADR 0011), checked against its published fixtures; the reward recomputed from the output tape equals the reward given to the trainer, per step (crosswalk row #99); a random policy episode replays to its output hash; admission is still the core's (ADR 0008): an illegal action is a taped rejection, not a silent drop |
| XM5-14b | S | IMP-02 | `xynthex-rl`: the rest of ADR 0016 section 9 | 14 | test 7, two controlled agents (batches, slots, per agent rewards); test 4, a taped `RateLimited` rejection, which needs a scenario with a rate limit (R-M2 has none); test 5, `DirectView` refused and a funding payment entering the account view only at its delayed delivery (ADR 0016 section 12); the policy hash per episode in the lockstep group (ADR 0016 section 7) |
| XM5-15 | S | IMP-02 | Python access to the environment. Conditional on D4. Starts when `tessera-rl` 0.3.0 (N-TR3, tessera-rl#272) is published on crates.io and PyPI; `xynthex-rl` then moves from `tessera-rl-core` 0.2 to 0.3. Invalid joint actions are refused actions, not errors (ADR 0016 section 15) | 14, `tessera-rl` 0.3.0 with N-TR3, or a wheel of its own (ADR 0016) | N-TR1 alone is not enough (ADR 0016 section 11); one Python episode gives the tape hashes of the same actions sent from Rust. Not a gate item unless D4 says so |
| XM5-16 | M | IMP-02 | The baseline, the trainer harness and the training run | 10, 13, 14, 09b | **built** (ADR 0016 section 14). D5 and D8 as decided; the training manifest block holds every parameter of section 6.1; the harness validates the block before any episode runs; one short training run in CI records its tapes and results, added with `add-training` (XM5-09b) |

### 3.4 Exit

| Id | Size | Owner | Slice | Depends on | Acceptance |
|---|---|---|---|---|---|
| XM5-17 | S | IMP-01 | CI job `registry:reproduce` on both reference targets, from a clean checkout | 09, 09b | section 6 item 5; the job fails on an empty registry; `docs/ci.md` updated |
| XM5-16b | M | IMP-02 | `results.xr` schema 2: one parity frame per chain with its expiry, the parity frames of the R-FULL family, and the five DES-METRICS 9.1 rows left by XM5-13 (fill quality per account, fill ratio by resting and never rested orders, `D_max` per lane, the ledger equity rounding bound, more than one chain) | 13, 16 | **built** (DES-METRICS 9.1). DES-METRICS 6, 9.1 and 10; the R-M2 results golden moves once, with the schema; the reader (`results::read`) reads schema 2; a library scenario entry carries the parity frames of its chains |
| XM5-18 | M | IMP-01 and IMP-02 | Library goldens, registry entries, the training run, the exit gate | 01 to 14, 02b, 09b, 16, 16b, 17 | section 6 |

### 3.5 Order and parallelism

Dependencies, as in the tables (an arrow points to the slice that needs
the other):

```
01 -> 02, 08
02 -> 02b, 14
02b -> 14
03 -> 12
04 -> 06, 10, 11
05 -> 09
06 -> 07, 09, 10, 11, 13
07 -> 09
08 -> 09, 14
09 -> 09b, 17
09b -> 16, 17
10 -> 11, 16
12 -> 13
13 -> 09b, 16, 16b
14 -> 15, 16
16 -> 16b
01 to 14, 02b, 09b, 16, 16b, 17 -> 18
```

IMP-01 follows the runtime spine: 01, 04, 06, 07, 08, 09, 09b, 10, 17.
IMP-02 follows the numbers, money and agents spine: 02, 02b, 03, 05,
12, 13, 11, 14, 15, 16, 16b. Both share 18. The spines meet at 08 and 14
(the lockstep seam) and at 06 and 13 (the configuration the metrics read).

**Can start now, in parallel** (X-M3 and X-M4 are closed, so section 3.6
blocks nothing): the design slices with no dependency, XM5-01 (DES-LOCK),
XM5-03 (DES-METRICS), XM5-04 (DES-SCEN) and XM5-05 (DES-REG). XM5-02
is drafted (ADR 0016) and is accepted after XM5-01. XM5-02b, being an
upstream release, is the longest lead: its upstream issue may be opened
in parallel with XM5-01 once the owner authorizes it, since ADR 0016
section 10 does not depend on D1 or D2; its PR merges after ADR 0016
is accepted. XM5-12 follows XM5-03. No
runtime slice can start before its design slice merges.

### 3.6 What each slice needs from X-M3 and X-M4

X-M3 and X-M4 are closed on main, so every requirement below is met.
The table is kept for the reasons it records.

| Needs | Slices | Reason |
|---|---|---|
| X-M2 only | 01, 02b, 05, 08, 12 | CORE 4.2 defines lockstep as AFAP with controlled agents, so 08 needs no paced mode, provided D1 keeps the section 5.4 path; 02b and 12 are PRs in market-maker-rs |
| X-M3 design | 02, 03, 04 | the spaces, the hedge and liquidation terms of the metrics, and the scenarios are written over the full instrument set and the liquidation rules (ADR 0009) |
| X-M3 code | 06, 07, 09, 10, 11, 13, 14, 16, 17 | the configuration schema, the lifecycle and the accounts they encode or read; 06 and 07 extend the R-FULL blocks and `replay_rfull_dir` of `run_files.rs` |
| X-M4 code | 18 (section 6 item 1, the paced replay, through `scheduler/paced.rs`); 08 only if D1 picks the ingress queue (`scheduler/ingress.rs`) | the paced mode and ingress are merged |

No slice needs the gateway, FIX, SBE or the frontend.

## 4. Upstream issues

Facts checked read-only on 2026-11-14:

- crates.io: `tessera-rl` 0.2.0 published 2026-11-14 (0.1.0 on
  2026-11-04), with `tessera-rl-core`, `-num`, `-macros` and `-engine`
  at 0.2.0, with breaking changes against 0.1; `tessera-rl-py` is still
  the 0.0.1 placeholder. XM5-14 pins `tessera-rl-core` 0.2. N-TR1 is
  still unreleased.
- market-maker-rs#92 (M2-09, baseline evaluation harness with
  attribution) closed 2026-11-06.
- market-maker-rs#99 (M4-01, observation, action and reward spaces)
  closed 2026-11-06. Its `rl` module is bound to the market-maker-rs
  kernel: `RlSpec` is built only inside `RlEnv::new`
  (`src/rl/env.rs:522`); `ObservationSpace::new` and `feature_vector`
  are `pub(super)`; `RewardMark` has only `LastCompletedRow` (ADR 0016
  section 10).
- market-maker-rs#100 (M4-02, external RL trainer) closed 2026-11-06.
  It is the `mm-rl-bridge` crate, `publish = false`: not released.
- market-maker-rs latest release v0.7.1 (2026-11-10, also on crates.io);
  v0.7.0 (2026-11-09) notes list the `rl` spaces, an experiment harness
  with metric attribution, and a Python bridge.

ADR 0016 section 10 checked the spaces: #99 does not satisfy XM5-14,
and XM5-02b is the change it needs. Whether 0.7 holds every metric
DES-METRICS needs is for XM5-03 to check; XM5-12 is the delta. The
section 4 amendments of ADR 0016 section 11 are applied here and become
final when ADR 0016 is accepted.

The rule is "released before merge" (vision 4.8): an upstream change is
used only from a published release. This applies to dev dependencies and
to Python packages too.

| Id | Status for X-M5 | Gates | Fallback |
|---|---|---|---|
| `tessera-rl-core` 0.2 on crates.io (INV-TR 10 issue 10) | **released** (0.2.0, 2026-11-14; breaking against 0.1). Needed for D3 (b) restricted (ADR 0016 section 2), which uses only public plain types | XM5-14 | none: the owner accepted D3 (b) restricted, and (c) is rejected |
| N-TR1 (Python registration for third-party environments; action spaces beyond one `Discrete` head) | unreleased; `tessera-rl-py` is still 0.0.1. Not enough alone for XM5-15 (ADR 0016). An issue on tessera-rl may be opened when XM5-15 needs it (owner, 2026-11-14) | XM5-15, with N-TR3 | the Rust path of XM5-14 and XM5-16 (D4 a) |
| N-TR3 (supported view constructors or a host-driven environment interface; ADR 0016 section 2) | not needed by the gate. Covered by tessera-rl#272 (`HostEnvironment`, `HostPool`, `register_host!`, `Space::heads`); target release 0.3.0, not yet published. XM5-15 starts when 0.3.0 is on crates.io and PyPI, and `xynthex-rl` moves from `tessera-rl-core` 0.2 to 0.3 then | XM5-15 | a wheel of `xynthex-rl` of its own |
| N-TR2 (PettingZoo adapter; integer or `f64` `Box` heads) | not needed | none | `f32` or discretised heads (INV-TR 7) |
| market-maker-rs#99 (M4-01 space specification) and XM5-02b | **needed** (ADR 0011). #99 is closed and its v0.7.0 module is not usable from Xynthex (ADR 0016 section 10); XM5-02b, under market-maker-rs#326 (owner authorized), is the release that satisfies this row | XM5-14 | none; a local copy of the spaces would break ADR 0011 |
| market-maker-rs#92 (metrics module) with XM5-12 | **needed** (ADR 0010); closed, released in v0.7.0 as `backtest::evaluation`; XM5-12 adds the delta under market-maker-rs#327 | XM5-13 | none; Xynthex defines no metric of its own |
| market-maker-rs#100 (M4-02 external RL trainer) | not used: `mm-rl-bridge` is `publish = false`, not released; D5 picks (c) | none | none needed |
| N-MM4 (queue-reactive and Hawkes flow agents) | optional, for XM5-11 flow | XM5-11 if used | the X-M3 flow agents |
| N-OS1 (OptionStratLib `libm` backend and cross-architecture goldens) | needed only if a library scenario agent prices with OptionStratLib and must stay `CrossPlatform` | XM5-10, XM5-11 if used | price through the core `b76` (CORE 8.5) |

UP-1 to UP-15 and U-1 to U-10 keep the status the X-M3 and X-M4 plans
give them. X-M5 adds none.

## 5. Sibling crates

| Crate | Role in X-M5 | Constraint |
|---|---|---|
| tessera-rl | the RL engine the environment binds to (vision 3, 5; D3) | used only from a published release (ADR 0011); only the plain types of `tessera-rl-core` (D3). The owner allows an issue on tessera-rl for anything else Xynthex needs (2026-11-14); no PR or branch there from Xynthex |
| market-maker-rs | home of the space specification (#99, ADR 0011) and of the metric definitions (#92, ADR 0010); the baseline's formula modules | changes to the spaces go through market-maker-rs#326 (XM5-02b; #99 is closed; owner authorized), and apply to both environments (ADR 0011). #113 evaluates the Xynthex environment and is not an X-M5 slice |
| arbitrage-rs | the parity edge the market efficiency metric already uses (X-M2 plan 3.6, 6.1); the arbitrageurs of the scenarios | no change expected; the version X-M3 pins |
| margin-rs | the liquidation and margin the scenarios exercise | the version X-M3 pins; it never writes balances (ADR 0009) |

**Rule for policies and trainers.** A lockstep controller is `External`
(CORE 5.6), whatever its code. Its run is reproducible through its tape
only (CORE 11 item 1). No claim of X-M5 rests on re-simulating a lockstep
run.

**Rule for transfer claims (ADR 0011).** A policy trained in one
environment is not evidence about the other. Every result names the
environment it was trained in and the one it was evaluated in.

## 6. Exit gate

X-M5 is done when all of the following hold on the merged code:

1. **A lockstep training run replays.** A training run of XM5-16 is
   recorded in lockstep mode, with run tier `External`. For every
   episode kept by the retention rule of D2, replaying the input tape
   under AFAP gives the recorded output hash on x86_64 Linux and on
   aarch64 macOS (CORE 11 item 1, CORE 9 item 4). One episode is also
   replayed under the X-M4 paced mode with the same hash (CORE 9 item 5).
   Evidence: a test in `crates/xynthex-cli/tests/` (not in
   `xynthex-scenarios`, which would need a dev-dependency cycle) records
   the gate's training run in the pipeline, replays it on the build that
   recorded it, and replays one episode paced. Amended by XM5-18: the
   other architecture is covered by the registry, not by passing tapes
   between jobs of one pipeline. The gate's training run is recorded at a
   commit on `main` (`scripts/registry-record.sh`), every episode of it a
   repository entry, and the `registry:reproduce` jobs replay every one at
   its recorded commit on both reference targets (item 5). No lockstep
   tape is replayed at a later commit: replay refuses a different core
   fingerprint (CORE 10.3), and the fingerprint covers the core source
   trees.
   It cannot pass vacuously: the test fails
   unless the run has at least `n_train` episodes, each with at least
   `n_act` accepted commands from a controlled agent (section 6.1).
2. **The agent trains.** The learning criterion of section 6.1 holds for
   that training run. The gate fails if any evidence condition of
   section 6.1 fails.
3. **The scenario library is golden.** Each of the five scenarios of
   vision 6 runs with a fixed seed and is stored as a golden. Its input
   and output hashes are identical on both reference targets in the CI
   cross-architecture comparison (CORE 9 item 3), and its replay equals
   its live run (CORE 9 item 4). The library scenarios are
   `CrossPlatform`. At most one scenario may be declared `SamePlatform`
   by DES-SCEN, with its reason; it is golden on its own target and must
   still replay to its output hash on both. Each scenario meets its
   occurrence condition (section 6.2).
4. **Standard metrics are reproducible.** For every library golden and
   for the evaluation episodes of item 2, the results file computed from
   the tape has the same hash on both targets, and the PnL decomposition
   reconciles to the ledger as DES-METRICS states (ECON 10.3). The
   ledger still sums to zero in every currency after every input
   (ECON 10; X-M2 plan section 6 item 3).
5. **A run is reproduced from the registry.** The registry holds at
   least one entry per library scenario and one entry for the training
   run. A clean checkout at the commit an entry records, on each
   reference target, runs `xynthex registry reproduce` and obtains, bit
   for bit: the recorded `output_hash` by replay; the recorded
   `input_hash` and `output_hash` by re-simulation for every
   `CrossPlatform` entry (CORE 11 item 2); and the recorded results
   hash. Evidence: the `registry:reproduce` job of XM5-17. It cannot
   pass vacuously: the job fails on an empty registry, on a missing
   scenario or training entry, and a negative test proves that a copy
   with one flipped byte is refused.
6. **Released dependencies only.** tessera-rl, market-maker-rs and every
   other core-set, agent and environment crate in `Cargo.lock` is a
   published release, and so is any Python package the gate uses
   (vision 4.8).

### 6.1 What "trains" means (gate item 2)

DES-ENV (XM5-02) fixes the exact definitions. The gate binds them to the
following shape, so the criterion cannot be chosen after the fact:

- **Declared before the run.** The training manifest block records: the
  training scenario; the training seed and the rule that derives each
  episode seed; the evaluation seeds `E`, disjoint from the training
  seeds; the baseline policy and its parameters; the score, which is one
  standard metric of section 6.3 or a declared function of them; the
  second evaluation set `E'` and the multiple `m_learn` of the noise
  floor; and `n_train`, `n_act`, `n_fill`, `n_eval`.
- **Three evaluations on the same seeds `E`.** The baseline; the policy
  before training (the control); the policy after training. Every
  evaluation episode is a lockstep run with its tape in the registry,
  and its score is computed from the tape by `xynthex-metrics`.
- **Noise floor.** The control is also evaluated on a second seed set
  `E'`, disjoint from `E` and from the training seeds, with
  `|E'| = |E|`. The noise figure `nu` is the larger of the absolute
  difference of the control's mean score on `E` and on `E'`, and the
  standard error of the control's score over `E`. `delta_learn` is
  not a free number: it is `m_learn * nu`, with the multiple
  `m_learn` declared before the run.
- **Criterion.** The training block declares the direction of the
  score: higher is better, or lower is better. The mean score of the
  trained policy over `E` is better than the control's, in that
  direction, by at least `delta_learn`. The comparison with the
  baseline is reported; whether it is gated is part of D8.
- **Evidence conditions.** The gate fails unless: `|E| >= n_eval`, with
  `n_eval` at least the minimum DES-ENV fixes, which is never below
  10; `m_learn >= 2`; `nu > 0` (amended by XM6-11: `nu = 0` is no longer
  refused by `add-training`; the criterion does not hold, the record is
  added with `passed` false, and the gate still fails);
  the run has at least `n_train` training episodes; the hash of the
  policy parameters differs before and after training; every training
  and evaluation episode has at least `n_act` accepted commands and
  `n_fill` fills of the controlled agent. Amended by XM5-09b: the
  accepted commands are counted as the accepted orders (the `orders`
  count of `results.xr`, DES-METRICS 10) of the controlled agent's
  account; a cancel or a replace is not counted. The
  block is rejected before the run if a value is missing or out of range.

Scores are exact `Decimal`, rounded half to even to 6 decimals when
reported (as the X-M2 plan 6.1). The reward the trainer sees may be
`f32` (INV-TR 3); the gate never compares `f32` values.

### 6.2 Occurrence conditions for the scenarios (gate item 3)

A scenario named "jump crash" in which no jump happens proves nothing.
DES-SCEN (XM5-04) defines, for each scenario, one occurrence condition
that is checked from the output tape and declared in the manifest, as
`crates/xynthex-scenarios/tests/rm2.rs` checks that funding and expiry
outputs occur in R-M2 short. The quantity each condition is built on:

| Scenario | Quantity the condition uses | Source of the quantity |
|---|---|---|
| Jump crash | the index `I_t` over a declared window | ECON 4; CORE 8.4 (jump kernel) |
| Vol spike | the mark volatility `sigma_mark` or the fundamental's volatility state | ECON 6.6 |
| Funding squeeze | the funding rate against its clamps, over declared funding instants | ECON 15.2, 15.3 |
| Expiry pinning | the settlement price against the strike grid at expiry | ECON 7, 9; ADR 0002 |
| Liquidity withdrawal | resting quantity at the top of the books over a declared window | CORE 5.5 (market data outputs) |

The thresholds, windows and mechanisms are in DES-SCEN
(`docs/design/scenarios.md` section 7), which closes D10.

### 6.3 Standard metrics: what DES-METRICS must fix

For each metric: its inputs on the tape, the sampling instants, the
eligibility rule, the unit, the rounding, and the per-account and
per-instrument breakdown. What the sources already give:

| Metric (vision 6) | Given by the sources | Not specified anywhere |
|---|---|---|
| PnL decomposition: spread, inventory, hedge, funding | computed from the journal; per fill the mark at fill time and the aggressor side, so the edge `(mark - price) * side` is available; the `realised`, `fees` and `funding` counters (ECON 10.3, 15) | the formula of each component; which positions count as hedge; where fees, settlement and liquidation flows go; the residual |
| Adverse selection | fills, marks and the index on the output tape (ECON 4, 5, 10.3) | the definition, the horizon and the reference price |
| Fill ratio | order and fill outputs (CORE 5.2, 8.3) | numerator and denominator (orders or quantity), the treatment of replaces and cancels |
| Market efficiency: parity deviation | defined for one chain: deviation, forward dispersion, executable edge, applicable views (X-M2 plan 6.1; ECON 17 P1) | the extension to every chain of the X-M3 set; aggregation across expiries |

### 6.4 Gate status (XM5-18)

Recorded at `61a699dffe16edb86f3e40f7e1a447bc4401de77` on `main` by
`scripts/registry-record.sh`; the registry holds 69 repository entries.

| Item | Status | Evidence |
|---|---|---|
| 1. A lockstep training run replays | met | `crates/xynthex-cli/tests/training.rs` (recorded in the pipeline, replayed by `add`, one `Trained` episode replayed paced); every episode of the gate's training record replayed on both targets by `registry:reproduce` (amended mechanism, item 1) |
| 2. The agent trains | met | the gate's training record in `registry/training/`: mean score of the control 0.101339 and of the trained policy 0.652175 over `E`, `delta_learn` 0.151420; `verify --gate` recomputes it |
| 3. The scenario library is golden | met | `crates/xynthex-scenarios/tests/library.rs` and `library_flow.rs` (hashes on both CI targets, replay equals live, occurrence conditions); one `scenario` line per library scenario in `registry/gate.txt` |
| 4. Standard metrics are reproducible | met | `results.xr` of every gate entry recomputed to `results_hash` by `registry:reproduce` on both targets; the ledger zero sum checked by every recorded run |
| 5. A run is reproduced from the registry | met when both `registry:reproduce` jobs pass, required from the MR that added `registry/` | `scripts/registry-reproduce.sh` on x86_64 Linux and on the M4 |
| 6. Released dependencies only | met | `scripts/released-deps-gate.sh` in `make ci`; the gate uses no Python package |

## 7. Decisions

Status on 2026-11-14 (section 7.1): D1, D2, D9 and D12 are accepted by the
coordinator and the reviewer; D3 to D8 are decided in ADR 0016, accepted
(!156), with D3 by the owner; D10 and D11 are closed by XM5-04 and XM5-05.
The plan amendments of ADR 0016 section 11 (the #99 row of section 4, D3,
D5, XM5-15 needing N-TR3) are final. Owner questions are in section 7.2.

| Id | Question | Options | Recommendation |
|---|---|---|---|
| D1 | How a controlled agent's actions enter the core. CORE 4.2 says they become the agent's commands at `t` as in section 5.4; CORE 7.3 lists lockstep controllers among the producers of the ingress queue, admitted at `max(t_now, t_last + 1 ns, t_prev)` for session items and at `t_last + 1 ns` for operator items (`docs/design/gateway.md` 4.2) | (a) the section 5.4 path only: no queue, no thread, arrival at `t + max(think + L, 1 ns)`; (b) the ingress queue of CORE 7.3 | (a), and amend the CORE 7.3 text. The action sequence is then the only outside input, and XM5-08 needs no X-M4 code. XM5-01 |
| D2 | Episodes, reset and tape retention | (a) each episode is one run with its own seed, `RunId` and tape; (b) one long run with resets inside it; (c) reset by restoring a venue snapshot | (a): it needs no checkpoint (none exists, CORE 10.1) and keeps CORE 11 item 1 per episode. Keep `inputs.xt` for every episode of the gate run and `output_hash` only (CORE 10.1 allows it). XM5-01 |
| D3 | Binding to tessera-rl. Its `Environment` needs a fixed-size, `Copy`, heap-free `State` and static infallible functions (INV-TR 3, 7); the core holds heap books (CORE 8.1, the book types of `xynthex-core`) | (a) a full tessera-rl `Environment` with the venue as plain-data state; (b) the Xynthex environment uses the tessera-rl space, action and step types over the lockstep seam, without `EnvPool` snapshot and fork; (c) no tessera-rl dependency, which amends vision 3 and 5 | (b) in the restricted form of ADR 0016 section 2: `tessera-rl-core` plain types only (`Space`, `DType`, `BoxBounds`, `AgentSlot`, `EpisodeEnd`), own action and step types, no hidden constructor, no `EnvPool`. The feasibility check is done (ADR 0016 section 2). (a) rebuilds the venue outside the core (against ADR 0008) and (c) changes the vision. Anything more needs N-TR3, through an issue on tessera-rl. The owner accepted that the restricted form meets vision 3 and 5 (section 7.2) |
| D4 | Python bindings in the gate. Vision 5 names "Gymnasium-like, Python bindings"; N-TR1 is unreleased | (a) the gate is Rust only and XM5-15 follows when N-TR1 is released; (b) the gate needs Python | (a): the exit criterion asks for an agent that trains in lockstep, not for a language |
| D5 | The trainer used as gate evidence | (a) the market-maker-rs#100 external trainer, from a release; (b) the tessera-rl Python PPO tool, which needs D4 (b); (c) a small learner inside `xynthex-rl`, test only | (c): #100 is `mm-rl-bridge`, `publish = false`, not released, so (a) breaks the release rule; (b) needs D4 (b). The criterion of section 6.1 is the same for all |
| D6 | Spaces and reward over about 650 books with fixed-capacity `f32` or discrete heads (INV-TR 7) | (a) the M4-01 specification unchanged; (b) M4-01 plus a declared Xynthex profile (instrument subset, depth, discretisation), added through #99 | (b), through XM5-02b in market-maker-rs (a new issue, #99 is closed) and never as a local copy (ADR 0011) |
| D7 | Controlled agents in the gate run. ADR 0011 says the environment is multi-agent; the exit criterion says "an RL agent" | (a) one controlled agent, with a multi-agent test of the API in XM5-14b; (b) two or more trained at once | (a) |
| D8 | The learning criterion | (a) the trained policy beats its untrained control by `delta_learn`, a declared multiple of the measured noise (section 6.1), on held-out seeds, baseline reported; (b) as (a) and it must also beat the baseline; (c) a trend in the training return | (a). (c) can be met by noise, and (b) makes the gate depend on the strength of the baseline |
| D9 | Home of the venue-level metrics. ADR 0010 puts metric definitions in market-maker-rs#92 and says Xynthex defines none; the parity metric is defined in the X-M2 plan 6.1, its edge is in arbitrage-rs and its sampling in `gate.rs` | (a) participant metrics in #92, the parity edge stays in arbitrage-rs, Xynthex keeps sampling rules only, recorded as a note to ADR 0010; (b) everything moves to #92; (c) Xynthex owns venue metrics, amending ADR 0010 | (a) |
| D10 | Mechanism and parameters of each scenario. The kernel has constant `sigma` and jump rate; no document defines a squeeze, pinning or withdrawal | (a) declared scheduled regime changes, recorded as inputs, so the event always occurs; (b) stochastic regimes on the `FUNDAMENTAL` and `SCENARIO` streams (CORE 6.2); (c) both, with (a) for the goldens | (c). XM5-04. `xynthex-kernels` is in the core fingerprint, so the regime change lands in one early MR (XM5-10) that shows the existing goldens unchanged |
| D11 | Registry layout and identity. `RunId` is equal for every execution of a scenario and seed, and two `External` executions have different tapes (CORE 7.1, 11) | (a) entry id is a hash over the manifest hash, `input_hash`, `output_hash` and results hash, with `RunId` and `ExecutionId` as indexes; (b) entry id is `(RunId, ExecutionId)`. Storage: in the repository, in an external store addressed by hash, or both by size | (a), with gate entries in the repository under a declared size limit, on the DES-REG condition that the evaluation role and the policy hash go in a hashed manifest block or in an index. XM5-05 |
| D12 | Crate layout | (a) the four new crates of section 2; (b) modules inside `xynthex-scenarios` | (a), and the `xynthex` binary moves to a new crate `xynthex-cli` that depends on `xynthex-scenarios`, `xynthex-registry` and `xynthex-rl` (section 2), so `xynthex-scenarios` becomes test only and there is no cycle |

### 7.1 Decisions

| Id | Outcome | Status (2026-11-14) | Reason today | Closes |
|---|---|---|---|---|
| D1 | (a) | decided in `docs/design/lockstep.md` (XM5-01) | lockstep stays AFAP with no thread; ingress is merged (`scheduler/ingress.rs`) but would bring wall time into a training run | XM5-01 |
| D2 | (a) | decided in `docs/design/lockstep.md` (XM5-01) | still no venue checkpoint; one run per episode keeps CORE 11 item 1 | XM5-01 |
| D3 | (b) restricted (ADR 0016 section 2) | decided in ADR 0016 (accepted, !156) | the feasibility check is done: a full `Environment` needs a `Copy` state, which the heap books are not | XM5-02 |
| D4 | (a) | decided in ADR 0016 (accepted, !156) | `tessera-rl-py` is still the 0.0.1 placeholder and N-TR1 is unreleased | XM5-02 |
| D5 | (c) | decided in ADR 0016 (accepted, !156) | #100 is `mm-rl-bridge`, `publish = false`, not released | XM5-02 |
| D6 | (b) | decided in ADR 0016 (accepted, !156) | the v0.7.0 spaces are bound to the market-maker-rs kernel; the profile goes through XM5-02b | XM5-02 |
| D7 | (a) | decided in ADR 0016 (accepted, !156) | the exit criterion names one agent | XM5-02 |
| D8 | (a) | decided in ADR 0016 (accepted, !156) | independent of the baseline's strength | XM5-02 |
| D9 | (a) | decided in `docs/design/metrics.md` and the ADR 0010 note (XM5-03) | #92 shipped as `backtest::evaluation` in v0.7.0; the parity edge stays in arbitrage-rs | XM5-03 |
| D10 | (c) | decided in `docs/design/scenarios.md` (XM5-04) | the kernel still has constant `sigma` and jump rate; `xynthex-kernels` is in the core fingerprint, so XM5-10 shows the existing goldens unchanged | XM5-04 |
| D11 | (a), with the DES-REG condition | decided in `docs/design/registry.md` (XM5-05) | the three evaluations of section 6.1 on `E` share one `RunId` per seed, so the entry id cannot rest on `RunId`, and the evaluation role and policy hash must be recorded where a hash or an index sees them | XM5-05 |
| D12 | (a), binary in `xynthex-cli` | accepted by coordinator and reviewer | the environment and the registry are used outside tests; `xynthex-cli` keeps `xynthex-scenarios` test only without a cycle | plan review |

### 7.2 Owner questions

- **D3 and the vision (answered 2026-11-14).** The owner accepted the
  restricted (b) of ADR 0016 section 2: `xynthex-rl` uses only the
  plain types of `tessera-rl-core` (`Space`, `DType`, `BoxBounds`,
  `AgentSlot`, `EpisodeEnd`) and no tessera-rl `Environment`, and this
  meets "tessera-rl environment" in `docs/plan/vision.md:119` and
  `:141`. If Xynthex needs anything else from tessera-rl, an issue may
  be opened on tessera-rl.
- **Outward steps in market-maker-rs (owner authorization).** The PR of
  XM5-02b under market-maker-rs#326, and the PR of XM5-12 under
  market-maker-rs#327.
