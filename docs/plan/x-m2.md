# X-M2 plan: the MVP venue

Status: draft for review by COORDINATOR, REVIEWER-2 and REVIEWER.
It is built from vision section 7, `docs/design/core-sequencer.md`
(CORE), `docs/design/economics.md` (ECON), `docs/design/bench-1.md`, and
ADRs 0001 to 0006 and 0008 to 0013. ADRs 0008 to 0013 are merged with
consensus (!11, 00359e0).
Milestones use the prefixes of ADR 0013: `X-` for Xynthex and `BL-` for
the sibling-crate backlog.

## 1. Scope

From vision section 7 and ECON decision P1:

- **Instruments:** XYZ spot, the XYZ perpetual, one option chain (calls
  and puts on one expiry), and one dated future on that chain's expiry.
- **Participants:** one market maker, one arbitrageur, and the fundamental
  process.
- **Core:** the sequencer, the books, admission, reference prices, the
  ledger, and recording (tape, manifest and replay).

### 1.1 Built in X-M2

| Area | Source | Content |
|---|---|---|
| Scheduler and clock | CORE 2, 3, 4.1 | event queue `(t, class, sub, ins)`, the same-instant table (CORE 2.2), `SimBookClock`, AFAP mode |
| Randomness | CORE 6 | one seeded stream per agent and per fundamental, distributions on `libm` |
| Router and books | CORE 8.1 to 8.3 | linear books on orderbook-rs, option leaves on OCOB, collar IOC for market orders, order table, trade capture and STP reconciliation |
| Admission | ECON 11.2, CORE 8.3, ADR 0008 | rate limits, the M2 collateral check, the risk-reducing exception, taped rejections |
| Reference prices | ECON 4 to 7, CORE 8.4, 8.5 | index from the fundamental, impact prices, marks, the option mark forward, Black-76 on `libm`, TWAP fixings, seed marks at listing |
| Lifecycle | ECON 3.6, 9, CORE 2.2 sub-steps 2.6, 2.7 | initial listing at `t_0`, expiry of the chain and the future, cash settlement at the index TWAP (ADR 0002) |
| Funding | ECON 15 | premium samples, the funding rate, snapshot payments |
| Ledger and collateral | ECON 10, 11, ADR 0009 | zero-sum journal, positions and PnL, fees, endowments, the CCP account, `CollateralView`, `Default` and `debt`, margin rounding (ECON 2.2 rule 6) |
| Fundamental | CORE 8.4, ADR 0006 | exogenous GBM and jump kernel on `libm` |
| Agents | CORE 5 | in-process agent API, latency, market data feeds and replicas, determinism tiers; the MM and the arbitrageur |
| Recording | CORE 10 | `xenc` input and output tapes with CRC32C and chunked BLAKE3 (bench-1 section 5), the manifest, the replay oracle |
| Determinism enforcement | CORE 9 | lints and grep gate, golden scenarios, the cross-architecture job, replay equals live, observer neutrality, stream independence |

### 1.2 Not in X-M2

- **Clock modes:** lockstep (X-M5) and paced real time (X-M4).
- **Edge and frontend:** the gateway, FIX, SBE and WebSocket edges and the
  frontend (X-M4).
- **Instruments and lifecycle:** the full instrument set and rolls (X-M3).
- **Risk:** liquidation, the insurance fund, loss allocation and portfolio
  margin (X-M3, ADR 0009).
- **Excluded from v1:** inverse contracts, delivery and cross-venue legs
  (ADR 0012).
- **Performance:** the performance target N. ADR 0007 needs B4, which
  needs the full set. X-M2 records the B5 baseline only.

## 2. Repository layout

A Cargo workspace next to `bench/` with seven crates (D3, decided by
Joaquin 2026-11-02, amended the same day to add `xynthex-kernels`).

| Crate | Content | Rules |
|---|---|---|
| `xynthex-types` | ids, units, quanta, instrument config, `Decimal` publication rounding | core rules (CORE 2.4) |
| `xynthex-core` | router, books, order table, admission, reference prices, lifecycle, funding, ledger; calls `b76` in `xynthex-kernels` | core rules; no wall clock, no `HashMap`, no binary floats |
| `xynthex-kernels` | the float kernels: the seeded random streams and their `libm` distributions (CORE 6), `b76` (CORE 8.5) and the fundamental GBM and jump kernel (CORE 8.4) | core rules except the float ban: `f64` allowed, transcendentals only through the pinned `libm`; no wall clock, `HashMap`, environment or threads |
| `xynthex-driver` | scheduler, clock modes, latency, the registry of RNG streams per agent and feed (the streams themselves are in `xynthex-kernels`), fundamental, agent hosting, feeds | driver rules (CORE 2.4) |
| `xynthex-tape` | `xenc`, manifest, replay oracle | core rules |
| `xynthex-agents` | the X-M2 MM and arbitrageur | `CrossPlatform` tier |
| `xynthex-scenarios` | golden scenarios, R-M2 (B5), the exit gate harness | test only |

## 3. Slices

Every slice is one MR with consensus (REVIEWER-2 and REVIEWER), signed
commits and `make pre-push` clean. Sizes follow the backlog convention:

- **S:** one component and its focused fixtures.
- **M:** one bounded vertical slice.

In the tables, IMP-01 is IMPLEMENTER-01 and IMP-02 is
IMPLEMENTER-02.

### 3.1 Foundations

| Id | Size | Owner | Slice | Depends on | Acceptance |
|---|---|---|---|---|---|
| XM2-01 | S | IMP-01 | Workspace, toolchain pin, lints and CI on both reference targets | none | `clippy.toml` with the CORE 9 item 1 bans in core and agent crates; the grep gate for `f64` transcendentals; CI builds and tests on x86_64 Linux and aarch64 macOS |
| XM2-02 | M | IMP-02 | `xynthex-types`: ids, ticks, lots, cash quanta, `k_cash` validation, instrument config, publication rounding | 01 | ECON 2.1 and 2.2 rules 1 to 6 with fixtures; an instrument with a non-integer `k_cash` is rejected; overflow is an error |
| XM2-03 | M | IMP-01 | Scheduler and dispatch loop, `SimBookClock`, AFAP | 01, 02 | the CORE 2.2 table as the only order; property test that classes and sub-steps run in order; the class 0 to 3 versus class 4 split (rule 6) |
| XM2-04 | S | IMP-01 | RNG streams and `libm` distributions, in `xynthex-kernels` | 01 | CORE 6; stream independence property (CORE 9 item 7); golden draws equal on both targets |
| XM2-05 | M | IMP-02 | `xynthex-tape`: `xenc` frames, CRC32C, chunked BLAKE3 with append-before-apply, flush and seal, the manifest, and refusal of incompatible input | 02 | the bench-1 section 5 proposal for CORE 10.1; a torn tail is detected; every incompatibility of CORE 10.3 is refused (vision M1 requirement 1); CORE 9 item 12: the decoder is fuzzed and each incompatibility has a rejection test. Executing the replay oracle needs the core and belongs to XM2-18 |

### 3.2 Core

| Id | Size | Owner | Slice | Depends on | Acceptance |
|---|---|---|---|---|---|
| XM2-06a | M | IMP-01 | Router (CORE 8.1), linear books on orderbook-rs, the order table, collar IOC for market orders | 02, 03 | CORE 8.1 and 8.2; CORE 9 item 8 (differential book test, linear books only); a collar never trades through its limit |
| XM2-06b | M | IMP-01 | OCOB option leaves, arm, clear and take capture (CORE 8.3.1), replace with the one `inner()` write (8.3.2), STP reconciliation (8.3.3), two-phase admission holds | 06a, orderbook-rs 0.15.2, OCOB 0.14.3 | leaves built with tracking off, `SimBookClock` and the run as root namespace, without wall clock or entropy reads (UP-1, UP-13, UP-14); CORE 9 item 9 (committed trades once, fills against the books, on both backends; the ledger part is XM2-07c), item 10 (STP makers, `CancelMaker` and `CancelBoth`) and item 11 (replace and id reuse, five cases), on both backends; the CORE 10.2 wall clock surface banned and self-tested |
| XM2-07c | S | IMP-02 | Ledger postings from the order flow's fills | 06b, 07 | the CORE 9 item 9 property test extended so the ledger reconciles to zero after every input on both backends; fills of an error-after-fills prefix posted once |
| XM2-07 | M | IMP-02 | Ledger: accounts, zero-sum journal, positions and PnL, fees, endowments, CCP | 02 | ECON 10; reconciliation to zero after every input in a property test; fees truncate per fill |
| XM2-08 | M | IMP-02 | Collateral: `CollateralView`, `Healthy`, `ReduceOnly`, `Default`, `debt`, mandatory debits, margin rounding | 07, 09, 10 | ECON 11.1 and 11.2; the ECON 11.2 required test (collateral 40, IM 100); ECON 2.2 rule 6 with per-position fixtures equal to margin-rs `linear-im/1` |
| XM2-09 | M | IMP-01 | Index, impact prices, spot, futures and perp marks, TWAP fixings, seed mark at listing | 06a, 14 | ECON 4, 5, 7 and 5.1; `I_t = S_t` with fundamental before sampling (CORE 2.2 rule 1); publication rounding |
| XM2-10 | M | IMP-02 | `b76` on `libm` in `xynthex-kernels`, and the core option marks | 02, 09 | CORE 8.5 and ECON 6.8 golden and cross-architecture tests (N-X1); ECON 6 forward rules 1 to 3 and the branch order; undiscounted Black-76 with `D·m/N` in `Decimal` |
| XM2-11 | M | IMP-02 | Admission | 06b, 08 | ECON 11.2 pre-trade check with resting orders counted; the risk-reducing exception; rate limits; `InsufficientCollateral` taped; agents' own pre-checks never replace it (ADR 0008) |
| XM2-12 | S | IMP-02 | Perp funding | 07, 09 | ECON 15: premium samples, rate with clamps, snapshot payments rounded half to even per account, CCP absorbs the residual |
| XM2-13 | M | IMP-01 | Listing at `t_0`, expiry and cash settlement of the chain and the future | 06b, 07, 09, 10 | ECON 9 steps 1 to 5 and 3.6; CORE 2.2 sub-steps 2.6 and 2.7 and rules 2 to 4; settlement after the last fixing |
| XM2-14 | M | IMP-01 | Fundamental: `libm` GBM and jump kernel in `xynthex-kernels`, run by the driver on its own stream | 04 | ADR 0006 exogenous; golden path equal on both targets (N-X6); `CrossPlatform` tier |

### 3.3 Agents

| Id | Size | Owner | Slice | Depends on | Acceptance |
|---|---|---|---|---|---|
| XM2-15a | M | IMP-01 | Agent API (CORE 5.1, 5.2), decision to core input (5.4), determinism tiers (5.6) | 03, 06a | an agent descriptor with its tier; the run tier is the weakest agent tier and is in the manifest; commands reach the core only as class 3 inputs |
| XM2-15b | M | IMP-01 | Latency model (CORE 5.3) on the `LAT_IN`, `LAT_OUT` and `LAT_MD` streams (CORE 6.2), market data feeds and per-feed replicas (5.5) | 04, 15a, 06b | N-X3; observer neutrality (CORE 9 item 6); latency draws do not change other agents' draws (item 7) |
| XM2-16 | M | IMP-02 | Market maker | 10, 15b | see section 3.6 |
| XM2-17a-1 | M | IMP-02 | N-AR1 parity edge: three legs (call, put, same-expiry future), both directions, fees and multipliers | none in Xynthex; the arbitrage-rs PRs of ARB-00 to M4-04 merged | section 3.6, fixture E |
| XM2-17a-2 | M | IMP-02 | N-AR1 parity plan: three-leg execution with partial fills, residual per leg and fallback | 17a-1 | section 3.6, fixture P |
| XM2-17 | M | IMP-02 | Arbitrageur | 16, 17a-2, arbitrage-rs 0.1.0 published | TWAP-consistent put-call parity against the same-expiry future (ADR 0004); participant-side only (ADR 0013); the gate metrics of section 6.1 are computed from its run |

### 3.4 Exit

| Id | Size | Owner | Slice | Depends on | Acceptance |
|---|---|---|---|---|---|
| XM2-18 | M | IMP-01 and IMP-02 | Golden scenarios, replay oracle execution (CORE 10.3), R-M2 scenario (B5), cross-architecture job, parity metrics, exit gate | 01 to 17, 17a-1, 17a-2 | section 6 |
| XM2-19 | S | IMP-01 | BENCH-1 rerun: leaf with tracking off (UP-1), and the B5 baseline | 06b, 18 | bench-1 section 3.3 finding 2 measured exactly; B5 recorded as the X-M2 regression baseline |

### 3.5 Order and parallelism

Dependencies, as in the tables (an arrow points to the slice that needs
the other):

```
01 -> 02, 03, 04
02 -> 03, 05, 06a, 07, 10
03 -> 06a, 15a
04 -> 14, 15b
06a -> 06b, 09, 15a
06b -> 11, 13, 15b, 19
07 -> 08, 12, 13
08 -> 11
09 -> 08, 10, 12, 13
10 -> 08, 13, 16
14 -> 09
15a -> 15b
15b -> 16
16 -> 17
17a-1 -> 17a-2
17a-2 -> 17
18 -> 19
01 to 17, 17a-1, 17a-2 -> 18
```

IMP-01 follows the runtime spine: 01, 03, 04, 06a, 06b, 09, 13, 14,
15a, 15b, 19. IMP-02 follows the numbers, money and agents spine: 02,
05, 07, 08, 10, 11, 12, 16, 17a-1, 17a-2, 17. Both share 18. The spines meet at
06a and 09 (books and marks) and at 15a and 15b (agents).

### 3.6 Agent acceptance

**XM2-16, market maker.** Checked on the R-M2 scenario:

- quote presence after warm-up, per listed instrument and counting only
  collateral views (sub-step 2.8) where the instrument is not halted by
  expiry (sub-step 2.6). A side may be missing after a fill until the
  requote arrives, so the criterion allows for latency:
  - a resting bid or a resting ask is missing for at most `G_quote`
    consecutive views. `G_quote` is declared in the manifest, is at
    least 1, and covers the requote path of CORE 5.3: the execution
    report (`LAT_OUT`), the MM's decision, and the new order (`LAT_IN`).
    For drawn latencies the manifest states the quantile it covers;
  - the share of views with both a resting bid and a resting ask is at
    least `r_quote`, declared, with `0 < r_quote <= 1`;
- its position in each instrument stays within the inventory limit
  declared in the manifest;
- it receives zero `InsufficientCollateral` rejections, or at most a
  count declared in the manifest;
- it declares `CrossPlatform`, and its golden test passes on both targets;
- it prices options through the core `b76`, read-only (UP-3 fallback),
  and uses market-maker-rs only through modules that meet section 5.

**XM2-17a-1 and XM2-17a-2, parity adapter (N-AR1).** Both are PRs in
arbitrage-rs before its 0.1.0 release (D1 a). They take book prices,
`D(t, T)`, the index `I_t` and the fee parameters as values, so they
depend on no Xynthex crate. Both use exact `Decimal` arithmetic, no `std`
transcendentals and no `HashMap` or `HashSet` iteration
(`CrossPlatform`).

XM2-17a-1, the edge, for one strike `K` of the chain and the future on
its expiry `T`:

- the executable edge of both directions, from top-of-book prices and the
  published `D(t, T)`, in USDC per 1 XYZ:
  - reversal (buy call at ask, sell put at bid, sell future at bid):
    `D * (bid_F - K) - (ask_C - bid_P) - fees`;
  - conversion (sell call at bid, buy put at ask, buy future at ask):
    `(bid_C - ask_P) - D * (ask_F - K) - fees`;
- one package is 1 XYZ of underlying on every leg: `Qc * M` is equal on
  all three legs (ECON 12), so with the defaults it is 10 option
  contracts (`M = 0.1`) and 100 future contracts (`M = 0.01`);
- the fee of each leg on the package, truncated to cash quanta on its
  own (ECON 10.4): options by `underlying_capped`,
  `trunc_to_quanta(min(bps * I_t * contracts * M / 10_000, cap * premium))`,
  and the future by `notional` at its taker rate.

Fixture E (ECON defaults: option taker 3 bps with `cap` 12.5 %, future
taker 5 bps). Inputs: `D = 0.99`, `I_t = 101.4037`, future bid 101.50 and
ask 101.60.

| `K` | call bid / ask | put bid / ask | direction | gross | fees: call, put, future | net |
|---|---|---|---|---|---|---|
| 100 | 6.00 / 6.10 | 4.90 / 5.00 | reversal | 0.285 | 0.030421, 0.030421, 0.050750 | **0.173408** |
| 100 | | | conversion | -0.584 | 0.030421, 0.030421, 0.050800 | -0.695642 |
| 80 | 21.40 / 21.60 | 0.05 / 0.10 | reversal | -0.265 | 0.030421, 0.006250, 0.050750 | -0.352421 |
| 80 | | | conversion | -0.084 | 0.030421, 0.012500, 0.050800 | **-0.177721** |

The executable edge is the larger direction (in bold). The fixture checks
truncation (`3 * 101.4037 / 10_000 = 0.03042111` becomes 0.030421) and
the premium cap binding on the deep out-of-the-money put at `K = 80`.

XM2-17a-2, the plan: a three-leg plan that extends the
`legs::TwoLegPlan` semantics (per-attempt `cum_qty`, overfills recorded,
the fallback acts on the excess only) to three legs, with a residual per
leg and the policies Abort, Unwind and Complete.

- The package grid `g` is the least common multiple of the legs' lot
  exposures `lot * M` in XYZ (0.1 XYZ with the defaults: one option
  contract is 0.1 XYZ, one future contract 0.01 XYZ). A plan whose target
  is not a multiple of `g` is rejected when it is built.
- The matched package is the smallest filled XYZ exposure over the three
  legs, rounded down to a multiple of `g`, so it is always executable in
  whole contracts on every leg.
- The excess of each leg is its fill minus the matched package, in whole
  contracts. Recovery orders are in whole contracts.

Fixture P: a reversal of one package at `K = 100` (buy 10 calls, sell 10
puts, sell 100 futures).

| Case | Fills: call, put, future | Matched | Excess: call, put, future | Expected |
|---|---|---|---|---|
| P1 | 10, 10, 100 | 1 XYZ | 0, 0, 0 | complete, no residual |
| P2 | 10, 6, 100 | 0.6 XYZ | 4, 0, 40 | Unwind: sell 4 calls, buy 40 futures; Complete: resubmit the sell of 4 puts until the deadline, then the fallback acts on the excess; Abort: the residual is recorded and left open |
| P3 | 10, 6, 101 | 0.6 XYZ | 4, 0, 41 | as P2, with the overfill of 1 future recorded; Unwind buys 41 futures |
| P4 | 0, 0, 0 by the deadline | 0 | 0, 0, 0 | expired, nothing to unwind |
| P5 | 10, 10, 55 | 0.5 XYZ (0.55 rounded down to `g`) | 5, 5, 5 | Unwind: sell 5 calls, buy 5 puts, buy 5 futures; never 5.5 option contracts |

## 4. Upstream issues

The rule is "released before merge" (vision 4.8): an upstream change is
used only from a published release.

| Id | Status for X-M2 | Fallback used |
|---|---|---|
| UP-1 | **needed.** Done in OCOB #172, released in 0.14.1 | none |
| UP-2 | not needed | Xynthex `SimBookClock`; no tracker on linear books |
| UP-3, UP-5, U-2 | not needed | the MM prices through the core `b76` (CORE 8.5) |
| UP-4, U-8 | not needed | agents use an explicit time to expiry; the router keys on `InstrumentId` |
| UP-6 | not needed | the router reads touched levels (CORE 8.3) |
| UP-7 | not needed | the Xynthex `libm` kernel (XM2-14) |
| UP-8 | conditional on B4 (CORE 14) | none |
| UP-9 | X-M4 | none |
| UP-10 | not needed | arm, clear and take capture on leaves (CORE 8.3.1) |
| UP-11 | not needed | reconciliation (CORE 8.3.3) |
| UP-12 | not needed | the one allowed `inner()` write (CORE 8.3.2) |
| UP-13 | **needed.** Done in OrderBook-rs #316; XM2-06b waits for the 0.15.2 release | none |
| UP-14 | **needed.** OCOB deterministic construction; XM2-06b waits for the 0.14.3 release | none |
| UP-15 | done: expiration_date 0.6, optionstratlib 0.24 and OCOB 0.15 keep the clock behind opt-in features, and the core graph has none (CORE 10.2) | bans stay, no `Days` in the core |
| U-1, U-4, U-5, U-6 | not needed | ECON 6 and 15 implement them in the core |
| U-3 | X-M3 (`book` vol source) | none in X-M2 |
| U-7 | not needed | Xynthex passes `Days` only |
| U-9 | not needed | observability only |
| U-10 | not needed | impact prices from `simulate_market_order` fills (ECON 5) |

## 5. Sibling crates

| Crate | Role in X-M2 | Constraint |
|---|---|---|
| market-maker-rs | formula modules for XM2-16 (published 0.6.x) | see the rule below; `backtest`, `data_feeds` and `execution` use `HashMap` and are not used by agents |
| arbitrage-rs | exact cost and plan primitives (`exact`, `FeeRate`, `legs`) and the three-leg parity adapter (XM2-17a-1 and XM2-17a-2), used by XM2-17 | D1 (a): arbitrage-rs 0.1.0 is published before XM2-17 merges. Its scope is ARB-00, M1-06, M3-06, M3-11A, M3-11B, M4-04, XM2-17a-1 and XM2-17a-2. A release-scope PR (version, CHANGELOG, crate metadata, `publish = true`) follows their merges, with consensus; Joaquin publishes |
| margin-rs | none in the core (ADR 0008, 0009). Optional: a dev test that `linear-im/1` and the core agree on per-position margin | released before merge applies to dev dependencies too. N-MG1 and N-MG2 are X-M3 |
| tessera-rl | none | X-M5 |

**Rule for agent dependencies (CORE 2.4 rules 3 and 5).** Every module an
X-M2 agent calls, in its own crate or a dependency, uses no `std` `f64`
transcendental and iterates no `HashMap` or `HashSet` on an observable
path. A module that breaks either rule makes the agent `SamePlatform`,
which the exit run does not allow.

## 6. Exit gate

X-M2 is done when all of the following hold on the merged code:

1. **Identical hashes across architectures.** The R-M2 scenario runs with
   a fixed seed and duration (B5 configuration: spot, perp, one chain,
   the dated future on its expiry, the MM, the arbitrageur, and a 100 ms
   fundamental step). The run must cover at least one funding cycle and
   the expiry of the chain and the future. Runs on x86_64 Linux and on
   aarch64 macOS must produce identical input and output tape hashes, in
   the CI cross-architecture job (CORE 9 item 3, N-X5). The run tier is
   `CrossPlatform`.
   Evidence: `crates/xynthex-scenarios/tests/goldens.rs`, in both CI jobs,
   against stored hashes (`docs/ci.md`).
2. **Bounded parity (D2 b).** With the arbitrageur on, for every strike
   the number of consecutive applicable views with an executable edge
   above `tau` (section 6.1) never exceeds `L_max`, declared in the
   manifest. The gate cannot pass vacuously: the evidence conditions of
   section 6.2 must hold, or the gate fails. The same scenario with the
   arbitrageur off is run as a control, and its metrics are reported but
   not gated.
3. **Ledger reconciles to zero.** In every currency, the sum over all
   accounts including the CCP is zero after every input. The journal
   replayed from the tape equals the final balances. Evidence:
   `spot_and_funding_entries_round_trip_through_the_tape` in
   `crates/xynthex-scenarios/tests/run_files.rs`, which adds a spot and a
   perpetual taker order to the recorded R-M2 short inputs. R-M2 short alone
   has no spot entry and an empty funding event.
   The owner accepted this as the item 3 evidence for X-M2 on 2026-11-09;
   agent-driven perpetual flow in the gate configuration is not required.
4. **Replay equals live.** The golden set is the four runs of
   `crates/xynthex-scenarios/tests/goldens.rs`: `golden_rm2_tiny` (three
   minutes, one strike), R-M2 short with seeds 7 and 8, and R-M2 short without
   the arbitrageur. For every golden scenario and for R-M2,
   replaying the input tape gives the recorded output hash (CORE 9
   item 4), and mode independence holds for AFAP replay (item 5).
   Mode independence is shown by replaying one tape under AFAP and under a
   paced mode in the test harness; a paced mode in the driver is X-M4.
5. **Released dependencies only.** OCOB is at 0.14.3 or later, orderbook-rs at 0.15.2 or later,
   arbitrage-rs is at 0.1.0 or later, and every core-set and agent crate
   in `Cargo.lock` is a published release (vision 4.8).

XM2-19 then records the B5 figures as the X-M2 regression baseline. That
is not part of the gate.

### 6.1 Parity metrics (ECON P1)

All quantities are in USDC per 1 XYZ, before the multiplier, and are
computed in exact `Decimal` from integer ticks and published values
(`D(t, T)`, the mark forward `F_A`, fees). They are reported rounded half
to even to 6 decimals.

- **Sampling.** At every collateral view instant `t` (sub-step 2.8) with
  `t_0 + W_warm <= t < T - W_twap`: after the declared warm-up, and before
  the TWAP window of the chain's expiry `T` opens. During the window, and
  after expiry, nothing is sampled.
- **Eligible strike.** A strike `K` is eligible at `t` when its call and
  put books both have a bid and an ask. The others are skipped and counted
  as a coverage figure.
- **Deviation (reported).** For each eligible strike,
  `d_K = (mid_C - mid_P) - D * (F_A - K)`, with mids from the books.
- **Forward dispersion (reported).** With `F_K = K + (mid_C - mid_P) / D`
  over the eligible strikes, the dispersion is `max_K F_K - min_K F_K`. It
  does not depend on `F_A`, and it needs at least two eligible strikes.
- **Executable edge.** The larger of the reversal and conversion edges of
  section 3.6, at the top of book, net of the fees of all three legs.
- **Applicable view (gated).** A view at `t` is applicable for strike `K`
  when:
  - the call, the put and the future each have a bid and an ask with at
    least `q_min` at the top (declared);
  - the arbitrageur is `Healthy` with free collateral of at least the
    initial margin of one parity package.
- **Out of bound.** An applicable view whose executable edge exceeds the
  declared tolerance `tau` for some strike.
- **Runs, gaps and views that are not applicable.** A run is counted per
  strike over that strike's applicable views, in time order. A view that
  is not applicable for `K` (or a sample where `K` is not eligible)
  neither extends nor resets the run of `K`: it is skipped. So a run that
  is out of bound cannot be broken by a short loss of liquidity. The
  longest stretch of consecutive views that are not applicable for each
  strike is reported.
- **Per-strike counts (reported).** For each strike: sampled views,
  eligible views, applicable views, out-of-bound views, the longest
  out-of-bound run, the longest stretch that is not applicable, and the
  arbitrageur's executions on that strike.

`W_warm`, `q_min`, `tau`, `L_max` and the parameters of section 6.2 are
run parameters recorded in the manifest.

### 6.2 Evidence conditions for the parity gate

Gate item 2 fails if any of these fails on the run with the arbitrageur
on:

1. **Sampling window.** `t_0 + W_warm < T - W_twap`, so the sampling
   duration is positive. It is checked when the manifest is validated,
   before the run.
2. **Strike coverage.** Over the sampled views, the share of
   `(t, K)` pairs where `K` is eligible is at least `c_min`, counting all
   listed strikes.
3. **Gated strikes.** The manifest declares a set `S_g` of gated strikes
   (by default every listed strike). Each strike in `S_g` has at least
   `n_app` applicable views.
4. **Arbitrageur activity.** The run has at least `n_exec` arbitrageur
   executions, where an execution is a parity package with at least one
   fill on every leg (XM2-17a-2).

`c_min`, `S_g`, `n_app` and `n_exec` are declared. The manifest is
rejected before the run unless `0 < c_min <= 1`, `S_g` is a non-empty
subset of the listed strikes, and `n_app` and `n_exec` are at least 1.

## 7. Decisions

| Id | Question | Options | Recommendation |
|---|---|---|---|
| D1 | Where the X-M2 arbitrageur's logic lives | decided by Joaquin 2026-11-02: (a), XM2-17a-1 and XM2-17a-2 go into arbitrage-rs, and arbitrage-rs 0.1.0 is published before XM2-17 merges | section 5 |
| D2 | Parity bound | decided by COORDINATOR 2026-11-02: (b), an executable edge net of fees per strike, applicable views only, `L_max` consecutive views, control run kept | section 6 item 2 and 6.1 |
| D3 | Crate layout | decided by Joaquin 2026-11-02: the crates of section 2. Amended by Joaquin 2026-11-02: a seventh crate, `xynthex-kernels`, holds the float kernels (`b76` and the fundamental), so the core, types and tape crates stay free of binary floats with no in-code exception | section 2 |
