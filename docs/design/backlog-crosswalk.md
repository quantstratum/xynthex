# Backlog crosswalk: market-maker-rs, margin-rs, arbitrage-rs, tessera-rl vs Xynthex

**Note of 2026-11-10 (ADR 0014).** This document is a record of
2026-11-01 and 2026-11-02 and is not rewritten. ADR 0014 has since
decided the following, and it prevails where the text below differs:

- **margin-rs exists.** The statements that margin-rs has no local
  checkout and "no crate yet" (section 0; X2 and X3 in section 5.1)
  described that date. ADR 0014 reads a local checkout (`342b2de`,
  version 0.1.0, unpublished).
- **X2:** (a) stays for X-M3: the core ledger is authoritative.
- **X3:** (b) is taken for X-M3: the core calls pure margin-rs
  functions synchronously, for the margin rule and the liquidation
  plan only.
- **X6:** decided as option (a), privileged-immediate, in core sub-step
  2.9. Cancelling the account's resting orders first is now a decision.
  The loss is covered by the insurance fund and then by
  auto-deleveraging, both in the core ledger.
- **N-MG1 and N-MG2 (section 3.2)** have the scope of ADR 0014 section
  6. N-MG1: a view type with `im`, `mm`, `state`, `debt`, positions and
  reservations at one `seq`. N-MG2: a liquidation plan over options and
  under the scenario rule, with the loss budget and a fee per
  instrument. N-MG2 no longer includes the insurance fund or loss
  allocation, and the rows of margin-rs#6 and #7 that give margin-rs
  the liquidation model mean the plan only.

Status: proposed (XWALK), round 2. Pending consensus of COORDINATOR, REVIEWER
and REVIEWER-2. Read only: no issue was created, edited or published.

## 0. Sources

**Xynthex reference:** `main` at `97f2f2d`. It contains:
- `docs/plan/vision.md`;
- ADR 0001 to 0006;
- the inventories in `docs/design/inventory/`;
- `docs/design/core-sequencer.md` (DES-CORE, MR !8);
- `docs/design/economics.md` (DES-ECON, MR !7).

References:
- `CORE n` is a section of core-sequencer.md and `ECON n` a section of
  economics.md.
- `UP-n` are DES-CORE upstream issues (CORE 13) and `U-n` are DES-ECON
  upstream issues (ECON 18).

**Backlog source:** the issues as published on GitHub on 2026-11-01, read
at about 20:55Z with `gh issue list --state all`.

- The local backlog was not readable from this session: the host is
  `m4-host`, while COORDINATOR read the backlog on another host.
  - `.issues` of the local checkout of market-maker-rs is empty here.
  - There is no local checkout of margin-rs, arbitrage-rs or tessera-rl.
- COORDINATOR therefore chose option (c): cross-check what is
  published.
- All 52 backlog ids, M0-01 to M5-10, are published:

  | Repo | Issues | Range |
  |---|---|---|
  | market-maker-rs | 40 | #75 to #114 |
  | margin-rs | 6 | #2 to #7 |
  | arbitrage-rs | 5 | #2 to #6 |
  | tessera-rl | 1 | #40 |

- Not read:
  - the local `README.md`, `MIGRATION.md` and `backlog.json`;
  - the milestone directories;
  - any local file that is not one of the 52 issues. The local counts
    (84, 16, 15, 4) exceed the issue counts, which points to supporting
    files.

  Section 6 lists what to fill in once those are readable.

**Name clash:** the backlog's milestones M0 to M5 are **not** Xynthex's M0
to M5 (vision 7). This document writes them as `BL-M1` and so on, and
Xynthex's as `X-M1` and so on.

## 1. Findings

1. **Different centre of gravity.** The backlog is a market-maker-rs
   research roadmap. Its simulator is market-maker-rs's `BacktestEngine`:
   - made causal in BL-M1 (M1-01 to M1-03, M1-08);
   - fed by recorded Coinbase L3 data (M0-03, M0-04) and by calibrated flow
     models (M2-06, M2-07, M5-01).

   Its ledger and margin are margin-rs; hedging, funding and mark/index are
   arbitrage-rs; the RL adapter is market-maker-rs.

   Xynthex puts venue truth in its own deterministic core, on synthetic
   order flow:
   - matching and order lifecycle;
   - clock and latency;
   - ledger and admission;
   - marks, funding and settlement.

   The sibling crates are what Xynthex agents and margin-rs call, not the
   venue (vision 4.4, 4.5, 5).
2. **Most strategy and research issues align.** That is 28 of 52: the
   A-S, GLFT, micro-price, alpha, calibration, RL protocol and M5 spikes.
   They are participant-side work that Xynthex agents can use through pure
   formula modules (CORE 5.1; market-maker-rs inventory section 6).
3. **Venue mechanics overlap.** Twenty issues build, in the sibling repos,
   functions that Xynthex already designed in its core:
   - order lifecycle, clock and latency;
   - replay;
   - ledger and pre-trade gate;
   - instrument contracts;
   - futures and option lifecycle;
   - funding, mark and index;
   - the RL environment.

   In a library these are legitimate; the question is ownership, and
   section 4 proposes who should own what. Section 5.1 lists the ownership
   decisions.
4. **No issue conflicts with Xynthex as written.** A library that supports
   any of the following does not contradict Xynthex:
   - L3 research;
   - inverse contracts;
   - cross-venue hedging;
   - delivery settlement;
   - a single-agent environment.

   Fifteen issues would be **incompatible if adopted into Xynthex
   unchanged**; each row states the condition. The cases:
   - inverse contracts as Xynthex instruments (ADR 0003);
   - real L3 as a Xynthex input (vision 9; ADR 0006);
   - delivery or non-European settlement (ADR 0002);
   - liquidation in X-M2 (ECON 11.2);
   - cross-venue legs;
   - a ledger, gate, funding or latency source that bypasses the ECON or
     CORE rules.

   Section 5.2 lists the decisions that keep them apart.
5. **No Xynthex prerequisite is in the backlog.** None of the DES-CORE or
   DES-ECON upstream items appears: not the M2 blocker UP-1, nor UP-10 to
   UP-12, U-7 or U-10. Nor do the Xynthex-side tasks: the `libm` Black-76,
   the seed mark, feeds, the `Default` account state, and the
   cross-architecture CI job. Section 3 proposes them as new issues with
   their target repo.

## 2. Crosswalk per issue

Verdicts describe the issue as written, as a library or research task:
- **aligned:** compatible with Xynthex, no ownership question;
- **overlaps:** the same function exists in a Xynthex design; the note
  names the ownership question;
- **outside:** no Xynthex counterpart.

The column "If adopted into Xynthex unchanged" is separate. It states
whether using the issue's result as the Xynthex implementation, as is,
would contradict an accepted Xynthex decision, and under what condition.
It covers effective incompatibilities only, not ownership.

### 2.1 BL-M0: reproducibility and contracts

| Issue | Title | Xynthex reference | Verdict | If adopted into Xynthex unchanged | Note |
|---|---|---|---|---|---|
| tessera-rl#40 | M0-01 Tessera test selection on an immutable commit | tessera-rl inventory 5, 6; vision 7 X-M5 | aligned | compatible | Evidence only. The tessera-rl inventory's phase 2 rule (no Xynthex PRs or issues while phase 2 is active) is not broken: Joaquin filed this one. |
| market-maker-rs#75 | M0-02 Reproducible build and test evidence for 0.6.1 | vision 4.8; market-maker-rs inventory 2 | aligned | compatible | The Xynthex inventory pins `5213456` (0.6.0), while the backlog targets 0.6.1 at `70814a3`. The inventory pin should be refreshed when Xynthex first depends on the crate. |
| market-maker-rs#76 | M0-03 Coinbase BTC-USD L3 capture | vision 9 (no real connectivity in v1); ADR 0006 | outside | **incompatible**: real L3 as a Xynthex input contradicts vision 9 and ADR 0006 (X7) | Fine as market-maker-rs research. Xynthex does not consume real data in v1. |
| market-maker-rs#77 | M0-04 L3 book reconstruction and queue limits | CORE 7.1 (exact `OrderId`), 8.3 (L2 deltas) | outside | compatible | Xynthex knows queue position exactly by construction. Its output tapes could serve as ground-truth L3 fixtures for the reconstructor (proposal N-MM3). |
| market-maker-rs#78 | M0-05 Financial contracts for spot, futures, perps, options | ECON 3, 9, 10, 12, 15; ADR 0002 to 0004 | overlaps | **incompatible** in part: inverse contracts as Xynthex instruments contradict ADR 0003 (X5); liquidation events in X-M2 contradict ECON 11.2 (X6) | Ownership question: the issue makes market-maker-rs the owner of the contract vocabulary (X4). Inverse support and liquidation events in a library are fine; see the adoption column. |
| market-maker-rs#79 | M0-06 Minimal integration scenario and real quoting benchmark | CORE 14 (B4 agent pricing cost) | aligned | compatible | Its measured quoting cost informs the Xynthex B4 estimate. |

### 2.2 BL-M1: causal simulator, ledger, gate, adapter

| Issue | Title | Xynthex reference | Verdict | If adopted into Xynthex unchanged | Note |
|---|---|---|---|---|---|
| market-maker-rs#80 | M1-01 Persistent order events, causal lifecycle, simulated clock, total order for equal timestamps | CORE 2.1, 2.2 (key `(t, class, sub, ins)`), 5.4, 8.3 | overlaps | **incompatible** if its equal-timestamp rule differs from CORE 2.2: tape replay would not match | In Xynthex runs the core owns the venue lifecycle. The backtest keeps its own for historical replay. The two tie-break rules should agree (decision X1). |
| market-maker-rs#81 | M1-02 Wire `FillModel` into the backtest engine | CORE 8 (real matching, no fill model) | outside | compatible (not used by Xynthex) | Xynthex fills come from matching. It omits the LCG bias of `ProbabilisticFillModel` (market-maker-rs inventory gap 7, issue 2); proposal N-MM2. |
| market-maker-rs#82 | M1-03 Latency and cancel/fill races | CORE 5.3 to 5.5 (feeds, `LAT_*` streams), 5.4 (1 ns floor), 6.2 | overlaps | **incompatible** if latency draws come from its own RNG instead of the CORE 6 streams: re-simulation tiers break | Xynthex gives these by construction, including cancel-after-fill (CORE 8.3.1). Owner in Xynthex runs: the Xynthex driver. |
| market-maker-rs#83 | M1-07 Financial `Environment` adapter for Tessera, in market-maker-rs | CORE 4.2 (lockstep); vision X-M5; tessera-rl inventory 7 | overlaps | **incompatible** as the Xynthex RL environment: single-agent over the backtester, not over the Xynthex core in lockstep (X-M5) | A single-agent environment in a library is fine. Duplication with X-M5 is an ownership question (X8). |
| market-maker-rs#84 | M1-08 Replay, snapshot and end-to-end equivalence | CORE 9, 10, 11 (tape replay, tiers) | overlaps | compatible | The method matches. Xynthex checkpoints are deferred past X-M2 (CORE 10.1). |
| margin-rs#2 | M1-04 Single ledger for cash, positions and fees | vision 4.5; ECON 10 (core ledger, zero-sum journal) | overlaps | **incompatible** as the Xynthex ledger of record unless it provides the ECON 10 zero-sum journal (CCP, FEES, EXTERNAL, INSURANCE accounts, invariant after every core input) and meets CORE 2.4 | Ownership question: the issue makes margin-rs the accounting authority, while vision 4.5 puts the ledger in the Xynthex clearing layer and has margin-rs read it (X2). |
| margin-rs#3 | M1-05 Pre-trade reservations and hard risk limits | ECON 11.2; CORE 8.3 (core admission) | overlaps | **incompatible** as admission authority unless its rules equal ECON 11.2 and the core calls it synchronously (X3) | Venue admission in Xynthex is authoritative, and a participant-side gate may pre-check. Decision X3. |
| arbitrage-rs#2 | M1-06 Net opportunity and basic band hedging | vision 5 (arbitrage-rs models); CORE 5 (agent API) | aligned | compatible | In Xynthex runs, hedge plans execute as agent commands through the agent API and core admission. |

### 2.3 BL-M2: baselines and order flow

| Issue | Title | Xynthex reference | Verdict | If adopted into Xynthex unchanged | Note |
|---|---|---|---|---|---|
| market-maker-rs#85 | M2-01 A-S baseline against independent fixtures | CORE 5.1; X-M2 "one MM" | aligned | compatible | A validated A-S is the natural X-M2 market maker. |
| market-maker-rs#86 | M2-02 GLFT against a numerical reference | CORE 5.1 | aligned | compatible |  |
| market-maker-rs#87 | M2-03 Walk-forward calibration | CORE 10.2 (agent parameters in the manifest) | aligned | compatible | In Xynthex the calibrated values enter as declared agent parameters. Calibration on real data is X7. |
| market-maker-rs#88 | M2-04 Stoikov micro-price | CORE 5.3 (feed replicas) | aligned | compatible | In Xynthex it reads the agent's feed replica. |
| market-maker-rs#89 | M2-05 Imbalance alpha and adverse selection | CORE 5.3; ECON 11.2 | aligned | compatible | Its risk-gate dependency is margin-rs#3; in Xynthex the gate is core admission (X3). |
| market-maker-rs#90 | M2-06 Queue-reactive order flow simulator | vision 3 (noise traders); CORE 5, 6 (agents, streams), 5.6 (tiers) | overlaps | compatible as an agent; `SamePlatform` at best if it keeps its own RNG instead of CORE 6 streams | In Xynthex, order flow comes from agents. A queue-reactive generator fits as a noise-trader agent on Xynthex streams and is `CrossPlatform` if it uses `libm` only. Proposal N-MM4. |
| market-maker-rs#91 | M2-07 Hawkes vs Poisson vs queue-reactive | same as #90 | overlaps | same as #90 | Same as #90. |
| market-maker-rs#92 | M2-09 Evaluation harness with attribution | vision 6 (standard metrics, experiment registry; X-M5) | overlaps | compatible | The metric definitions should be shared, not duplicated. Owner of the metrics module: decision X9. |
| margin-rs#4 | M2-08 Mark-to-market valuation and inventory stress | ECON 5, 6 (marks), 10.3 (PnL); vision 6 (scenario library) | overlaps | **incompatible** if stress overwrites venue marks, ledger or cash; compatible if it revalues under labelled scenario prices from an authoritative baseline | Venue marks are ECON's. margin-rs stress may revalue positions under labelled scenario prices, starting from the authoritative baseline (`CollateralView`, positions and reservations at the same `seq`, N-MG1). It never overwrites venue marks, the ledger or cash. |

### 2.4 BL-M3: derivatives, margin, funding

| Issue | Title | Xynthex reference | Verdict | If adopted into Xynthex unchanged | Note |
|---|---|---|---|---|---|
| market-maker-rs#93 | M3-01 Linear and inverse instrument specs and cashflows | ECON 3, 12; ADR 0003 | overlaps | **incompatible** in part: inverse specs as Xynthex instruments contradict ADR 0003 (X5); linear specs are an ownership question (X4) | Ownership of linear specs: X4. Inverse support in the library is fine for real-venue work. |
| market-maker-rs#94 | M3-05 Dated futures lifecycle, basis and roll | ECON 3.3, 3.6 (rolls in X-M3), 9, 16; ADR 0002 | overlaps | **incompatible** in part: delivery settlement contradicts ADR 0002 (cash at the index TWAP) | Split the work: venue settlement and rolls are Xynthex; roll planning and basis quoting are participant side, in market-maker-rs and arbitrage-rs. "Never settle on last price" matches ADR 0002 (TWAP). |
| market-maker-rs#95 | M3-07 Option pricing and Greeks; replace simplified chain pricing | ECON 6.8, 6.9; CORE 8.5 (core `b76`), 5.6 (tiers) | aligned | compatible for agents; never for exchange marks (CORE 8.5) | Agents pricing with OptionStratLib are `SamePlatform` until UP-3/UP-5 (U-2) land. Exchange marks never use OptionStratLib. |
| market-maker-rs#96 | M3-08 Volatility surfaces (SVI, static arbitrage) | vision 5 (OptionStratLib owns surface and SVI); ECON 6.6 `book` source, U-3 | overlaps | compatible | Ownership: vision 5 puts surfaces in OptionStratLib, while the issue puts them under market-maker-rs `options`. Decision X10. |
| market-maker-rs#97 | M3-09 Option expiry, exercise and settlement lifecycle | ECON 9; ADR 0002 | overlaps | **incompatible** in part: physical settlement and non-European styles contradict ADR 0002 | Venue exercise and settlement are Xynthex (European, cash, automatic exercise). The issue's physical delivery and other styles apply only outside Xynthex. |
| market-maker-rs#98 | M3-10 Capital-aware multi-asset and options quoting | ECON 11.1 (`CollateralView`) | aligned | compatible | In Xynthex runs it reads capital from `CollateralView`. |
| margin-rs#5 | M3-02 Portfolio risk replacing the vega proxy | vision 5 (margin-rs risk engine) | aligned | compatible |  |
| margin-rs#6 | M3-03 Collateral and initial margin per product and venue | ECON 11, 18 ("margin-rs v0.1 in X-M3") | overlaps | **incompatible** in X-M2 if a real-venue rulebook replaces the ECON 11.2 rule; compatible as margin-rs v0.1 in X-M3 | margin-rs owns it, consistent with ECON 18. It must consume the ECON 11.1 interface, including the `Default` state and `debt`, and Xynthex's synthetic rules, not only a pinned real-venue rulebook. Proposal N-MG1. |
| margin-rs#7 | M3-04 Maintenance margin and liquidation under stress | ECON 11.2, 11.3 (no liquidation in X-M2; margin-rs in X-M3) | overlaps | **incompatible** in X-M2 (ECON 11.2: no liquidation); compatible in X-M3 subject to X6 | margin-rs owns the liquidation model, consistent with ECON 18. The Xynthex-side mechanism is X6, proposed for X-M3. |
| arbitrage-rs#3 | M3-06 Perp funding, mark/index and spot-perp hedging | ECON 4, 5, 15 (venue index, mark, funding); ADR 0003 | overlaps | **incompatible** if its funding convention replaces ECON 15 as venue funding, or for inverse perps (ADR 0003) | Split the work: Xynthex computes venue funding, index and mark; arbitrage-rs estimates funding and builds spot-perp hedges as a participant. The issue's "linear or inverse" falls under X5. |
| arbitrage-rs#4 | M3-11 Multi-leg plans and cross-venue hedging | vision 9; Xynthex is one venue | aligned | **incompatible** in part: cross-venue legs have no counterpart in a single-venue Xynthex (X11) | Multi-leg plans within the venue are aligned (ADR 0004 relation set). The cross-venue part has no Xynthex counterpart (X11). |

### 2.5 BL-M4: RL

| Issue | Title | Xynthex reference | Verdict | If adopted into Xynthex unchanged | Note |
|---|---|---|---|---|---|
| market-maker-rs#99 | M4-01 Observation, action and reward spaces | CORE 4.2, 5; tessera-rl inventory 7 (`f32` heads, fixed capacity); ECON 10 | overlaps | compatible; the spaces should be shared with X-M5 (X8) | Deriving the reward from the exact ledger matches ECON 10. The spaces should be shared with the Xynthex X-M5 environment (X8). |
| market-maker-rs#100 | M4-02 External RL trainer | CORE 5.6, 11 (RL inference is `External`, reproducible through the tape) | aligned | compatible |  |
| market-maker-rs#101 | M4-03 Bounded residual quoting policy | CORE 8.3 (admission) | aligned | compatible |  |
| market-maker-rs#102 | M4-05 Classical vs pure RL vs residual RL | CORE 10, 11 (tapes) | aligned | compatible | Xynthex tapes make every run citable (vision 6). |
| market-maker-rs#103 | M4-06 Recurrent memory and decision frequency | CORE 4.2 (decision timers) | aligned | compatible |  |
| market-maker-rs#104 | M4-07 Offline RL feasibility | CORE 11 (re-simulation by tier) | aligned | compatible | Xynthex re-simulation gives counterfactual support that historical logs lack. |
| market-maker-rs#105 | M4-08 Constrained RL with hard limits | ECON 11.2 | aligned | compatible |  |
| arbitrage-rs#5 | M4-04 Learned hedge actions through the risk gate | CORE 8.3; ECON 11.2 | aligned | compatible |  |

### 2.6 BL-M5: advanced research

| Issue | Title | Xynthex reference | Verdict | If adopted into Xynthex unchanged | Note |
|---|---|---|---|---|---|
| market-maker-rs#106 | M5-01 MDQR neural order book generator | CORE 5.6 (tiers) | aligned | compatible | As a Xynthex flow agent it would be `SamePlatform` or `External`. |
| market-maker-rs#107 | M5-02 Hawkes Structured Networks | | aligned | compatible |  |
| market-maker-rs#108 | M5-03 Adversarial robustness | vision 6 (scenario library) | aligned | compatible | Xynthex scenarios are one stress source. |
| market-maker-rs#109 | M5-04 Consistent time travel vs chronological replay | | outside | compatible | Historical data only. |
| market-maker-rs#110 | M5-05 Relaver, quote duration and latency | CORE 5.3 (feeds), 8.3.1 | aligned | compatible | Xynthex is a continuous order book, matching the issue's warning about batch matching. |
| market-maker-rs#111 | M5-07 Quadratic rough Heston | ADR 0006; vision 5 (OptionChain-Simulator fundamental) | aligned | compatible | A candidate fundamental process later. It must meet the CORE 8.4 tier rules. |
| market-maker-rs#112 | M5-08 Regime adaptation and transfer across simulators | vision 6 | aligned | compatible | Xynthex is one of the simulators. |
| market-maker-rs#113 | M5-09 Multi-agent financial environment feasibility | vision 1, 3, X-M5; CORE 4.2, 5 | overlaps | compatible; it should evaluate Xynthex (X8) | Xynthex is the multi-agent environment by design. The feasibility study should evaluate Xynthex as the candidate (X8). |
| market-maker-rs#114 | M5-10 Consolidate results per product | vision 6 (experiment registry) | aligned | compatible |  |
| arbitrage-rs#6 | M5-06 Deep Hedging vs delta and no-trade bands | | aligned | compatible |  |

Totals:

| Verdict | Issues |
|---|---|
| aligned | 28 |
| overlaps | 20 |
| outside | 4 |

Fifteen issues are incompatible if adopted into Xynthex unchanged: five
only in part, and ten under a stated condition (a rule they must meet, or a
milestone).

## 3. Xynthex needs absent from the backlog: proposed new issues

These are proposals only, for Joaquin to publish if accepted. Each one
names its target repo and its Xynthex source. "Needed by" is the Xynthex
milestone, following CORE 13 and ECON 18.

### 3.1 Upstream libraries

| Id | Target repo | Title | Source | Needed by |
|---|---|---|---|---|
| N-OB1 | Option-Chain-OrderBook | Leaf order state tracker follows the leaf clock; tracking can be disabled | UP-1 | **X-M2 (blocking)** |
| N-OB2 | Option-Chain-OrderBook | `*_with_committed` variants of the `_full` add methods | UP-10 | not blocking |
| N-OB3 | Option-Chain-OrderBook | `update_quantity` wrapper that keeps priority on a size-down | UP-12 | not blocking |
| N-OB4 | Option-Chain-OrderBook | Price-level listener hook without `nats` | UP-6 | not blocking |
| N-OB5 | Option-Chain-OrderBook | Clock-injected Greeks timestamps and TTE; configurable symbol expiry instant | UP-4, U-8 | not blocking |
| N-OR1 | OrderBook-rs | `ManualClock`, and `set_clock` reaching an attached tracker | UP-2 | not blocking |
| N-OR2 | OrderBook-rs | Report STP-cancelled maker ids in `TradeResult` and `SubmitFailure` | UP-11 | not blocking |
| N-OR3 | OrderBook-rs | Integer impact price (exact total cost and filled quantity) | U-10 | not blocking (ECON 5 computes impact prices from `simulate_market_order` fills) |
| N-OR4 | OrderBook-rs | Optional instrument metadata in snapshots | U-9 | not blocking |
| N-OR5 | OrderBook-rs | Single-threaded book variant | UP-8 | conditional on benchmark B1 (CORE 14) |
| N-OS1 | OptionStratLib | Cross-architecture golden tests and a `libm` backend for pricing, Greeks, the IV iteration and simulation kernels | UP-3, UP-5, U-2 | not blocking for the core (CORE 8.5). Needed for `CrossPlatform` agents priced with OptionStratLib |
| N-OS2 | OptionStratLib | Volatility surface over expiries with static-arbitrage checks | U-3; overlaps market-maker-rs#96 (X10) | agents and analytics; not the `book` mark source (D10, ADR 0010 amended by XM3-05) |
| N-OS3 | OptionStratLib | Seasoned arithmetic-average (TWAP) European pricer | U-4 | optional |
| N-OS4 | OptionStratLib | Explicit year fraction in pricing; Black-76 IV with explicit forward and discount | U-5, U-1 | optional |
| N-ED1 | expiration_date | `get_years_at(now)` and `get_days_at(now)`; remove the thread-local mutation | U-7 | not blocking (Xynthex passes `Days`) |
| N-CS1 | OptionChain-Simulator (or OptionStratLib) | Externally stepped walk with an injected RNG | UP-7 | not blocking (Xynthex `libm` kernel, CORE 8.4) |
| N-IF1 | IronFix | Injectable clock for `SendingTime`; session-close hook for cancel-on-disconnect | UP-9 | X-M4 |

### 3.2 Sibling crates

| Id | Target repo | Title | Source | Needed by |
|---|---|---|---|---|
| N-MM1 | market-maker-rs | Synchronous, clock-free agent adapter for the Xynthex agent API: no `async`, no `SystemTime::now`, time passed in | CORE 5.1; market-maker-rs inventory gaps 5, 6 and issues 1, 5 | useful for X-M2, not a prerequisite: the X-M2 MM can call the pure formula modules directly (CORE 5.1) |
| N-MM2 | market-maker-rs | Fix the `ProbabilisticFillModel::next_random` range `[0, 0.5)` | market-maker-rs inventory gap 7, issue 2 | market-maker-rs only; fold into #81 |
| N-MM3 | market-maker-rs | Use Xynthex output tapes as ground-truth L3 fixtures for the reconstructor | CORE 10.1 | optional; extends #77 |
| N-MM4 | market-maker-rs | Queue-reactive and Hawkes generators usable as Xynthex flow agents on injected streams | CORE 5, 6; extends #90, #91 | X-M3 or later |
| N-MG1 | margin-rs | Consume the Xynthex `CollateralView` (ECON 11.1), including the `Default` state and `debt`, together with a positions and reservations view at the same `seq` | ECON 11, 18 | X-M3 |
| N-MG2 | margin-rs | Liquidation, insurance fund and loss allocation for the CCP shortfall | ECON 11.2, 11.3 | X-M3; overlaps margin-rs#7 (X6) |
| N-AR1 | arbitrage-rs | Relation set of ADR 0004 over Xynthex instruments: TWAP-consistent parity against the same-expiry future, option vs synthetic future, cash and carry, perp basis vs funding, calendar, box | ADR 0004 consequences; vision 3 | X-M2 arbitrageur (parity bound); full set X-M3 |
| N-TR1 | tessera-rl | Demonstrated need: Python registration for third-party environments (a Xynthex environment cannot be registered from outside, tessera-rl inventory 7), and action spaces beyond a single `Discrete` head in the Python bindings (order entry needs several heads) | tessera-rl inventory 7, 9, issues 1 and 3 | X-M5. **After phase 2** (tessera-rl inventory 6) |
| N-TR2 | tessera-rl | Optional extensions: a PettingZoo multi-agent adapter (needed only for several RL agents at once), and integer or `f64` `Box` action heads (`f32` or discretised heads work meanwhile) | tessera-rl inventory 9, issues 2 and 11 | optional, after phase 2 |

### 3.3 Xynthex itself

These go on the Xynthex GitLab tracker, not the GitHub backlog.

| Id | Title | Source | Needed by |
|---|---|---|---|
| N-X1 | Core `b76` module on `libm`, with golden and cross-architecture tests | CORE 8.5; ECON 6.8 | X-M2 |
| N-X2 | Seed mark at listing, sub-step 2.7 | CORE 2.2 rule 8; ECON 5.1 | X-M2 |
| N-X3 | Market data feeds and per-feed replicas | CORE 5.3, 5.5 | X-M2 |
| N-X4 | `Default` account state, `debt` and mandatory debits | ECON 11.1, 11.2 | X-M2 |
| N-X5 | Cross-architecture CI job (x86_64 Linux, aarch64 macOS) comparing golden tape hashes | CORE 9 item 3; vision X-M2 exit | X-M2 |
| N-X6 | `libm` GBM and jump fundamental kernel | CORE 8.4 | X-M2 |
| N-X7 | BENCH-1 harness, then ADR 0007 fixing N | CORE 14 | X-M1 close |

## 4. Proposed ownership principle

The rule that decisions X1 to X4 follow:

- **Xynthex core owns venue truth for Xynthex runs:**
  - matching and the order lifecycle;
  - clock and latency;
  - the ledger of record;
  - admission;
  - index, marks, funding, settlement and listing.

  This is vision 4.1 to 4.7, CORE and ECON. It is deterministic and taped.
- **The sibling crates own participant-side and model logic that Xynthex
  agents, margin-rs and research call:**
  - market-maker-rs: quoting formulas, calibration, signals, and its own
    backtester for historical data;
  - arbitrage-rs: relations, opportunities and hedge plans;
  - margin-rs: margin, risk and liquidation models over the Xynthex
    `CollateralView`;
  - tessera-rl: the generic RL engine.
- **Where both sides need the same definition, it has one home:**
  - contract units and cashflows: ECON 3, 12;
  - the tie-break and latency semantics: CORE 2.2, 5.4.

  The other side maps to it with an adapter and does not keep a second
  formula. This is the backlog's own rule in market-maker-rs#93 ("no
  divergent copies").

## 5. Decisions needed

Each entry gives options and a recommendation.
Ownership questions (5.1) are separate from conditions that keep an
adoption compatible (5.2).

**Decided 2026-11-02.** Joaquin accepted the recommendations below. They
are recorded in ADRs 0008 to 0013:

| ADR | Decisions |
|---|---|
| 0008 | X1, X3: the core is the venue (lifecycle, clock, latency, admission) |
| 0009 | X2, X6: ledger of record, collateral, margin rounding, liquidation proposal |
| 0010 | X4, X9, X10: shared definitions have one home |
| 0011 | X8: two RL environments |
| 0012 | X5, X7, X11, X13: v1 scope boundaries |
| 0013 | X12, X14: adoption conditions and milestone names |

### 5.1 Ownership questions

| Id | Question | Issues | Options | Recommendation |
|---|---|---|---|---|
| X1 | Who owns the causal order lifecycle, clock and latency | market-maker-rs#80, #82, #84 vs CORE 2, 5, 10 | (a) the Xynthex core is the venue for Xynthex runs, and the market-maker-rs backtester stays a historical backtester using the same tie-break and latency rules; (b) the market-maker-rs backtester becomes an adapter over the Xynthex core | (a) now; (b) can be evaluated after X-M2 |
| X2 | Ledger authority | margin-rs#2 vs vision 4.5, ECON 10 | (a) the Xynthex core ledger is authoritative in Xynthex runs, margin-rs reads `CollateralView`, and margin-rs#2 becomes the backtest/participant ledger; (b) the Xynthex core embeds a margin-rs ledger crate, which must meet CORE 2.4 and ECON 10 (zero-sum journal) and be released before merge (vision 4.8) | (a) for X-M2: margin-rs has no crate yet and vision 5 calls it "risk and margin engine". Revisit for X-M3 |
| X3 | Pre-trade gate authority | margin-rs#3, market-maker-rs#89, #101 vs ECON 11.2, CORE 8.3 | The core is the sole admitter in every option; admission stays deterministic and taped. (a) admission uses the ECON 11 module in the core; (b) the core calls pure margin-rs functions synchronously, with the margin-rs version and config pinned in the manifest (CORE 10.2) and meeting CORE 2.4 | (a) for X-M2, for scope reasons only: margin-rs has no crate yet. (b) stays open for X-M3. Agent-side pre-checks may be stricter than admission and never replace it. An agent that wants a venue-exact pre-check calls the same implementation as admission, not a copy of its rules |
| X4 | Contract vocabulary owner | market-maker-rs#78, #93 vs ECON 3, 10, 12 | (a) ECON is the source for Xynthex instruments, and market-maker-rs maps to it; (b) a shared contract crate extracted once two consumers exist (the backlog's own rule in #78) | (a), then (b) when market-maker-rs and arbitrage-rs both consume |
| X8 | Two RL environments | market-maker-rs#83, #99, #113 vs X-M5, CORE 4.2 | (a) both exist, with the market-maker-rs environment single-agent over the backtester and the Xynthex environment multi-agent in lockstep, sharing the M4-01 space specification; (b) only Xynthex | (a), with #113 evaluating Xynthex. Both respect the tessera-rl phase 2 rule |
| X9 | Metrics and evaluation harness owner | market-maker-rs#92 vs vision 6 | (a) metric definitions live in one public module, in market-maker-rs, and Xynthex X-M5 reuses it; (b) Xynthex owns them | (a), as a recommendation of this document. #92 asks only for a reusable public module for margin-rs and arbitrage-rs; it does not mention Xynthex |
| X10 | Volatility surface owner | market-maker-rs#96 vs vision 5, ECON 6.6, U-3 | (a) OptionStratLib (vision 5), with market-maker-rs consuming it; (b) market-maker-rs `options` | (a) |

### 5.2 Conditions for adopting into Xynthex

| Id | Incompatibility if adopted unchanged | Issues | Options | Recommendation |
|---|---|---|---|---|
| X5 | Inverse contracts as Xynthex instruments | market-maker-rs#78, #93; arbitrage-rs#3 vs ADR 0003 | (a) keep ADR 0003 (linear only in v1), with inverse support in the sibling crates for real-venue work; (b) amend ADR 0003 | (a) |
| X6 | Liquidation in Xynthex | margin-rs#7; arbitrage-rs#3; market-maker-rs#78 (liquidation events) vs ECON 11.2, 11.3 | X-M3 proposal only; no liquidation in X-M2. **Split of responsibilities:** the core owns the trigger (from the 2.8 collateral view), the account state and the cancellation of the account's resting orders; margin-rs owns the plan (what to close, in what order, size limits) and how it executes against real book liquidity. **Execution options:** (a) privileged-immediate: a core sub-step after 2.8 submits the margin-rs plan as orders at `t`, with no latency, crossing the book as it stands; (b) a liquidator agent driven by margin-rs, whose orders carry latency like any agent's. **In both options:** partial fills are allowed; unfilled size stays open; the residual deficit stays in `debt` and the CCP shortfall (ECON 11.2) until the insurance fund and loss allocation (N-MG2) cover it | (a) as the X-M3 starting proposal. "Liquidation does not race the account's own orders" is a proposed policy, not a decision: under (a) the account's resting orders are cancelled first, in the same input. The DES-CORE amendment must also update CORE 2.2 rule 2 and the property "samples see the books before `t`", because the sub-step changes books outside class 3. Any margin-rs code in the core must meet CORE 2.4 (integer or `libm` only, no `HashMap`) and vision 4.8 (released before merge) |
| X7 | Real L3 data as a Xynthex input | market-maker-rs#76, #77, #87, #90 vs vision 9, ADR 0006 | (a) real data only for market-maker-rs research and calibration, with Xynthex consuming declared parameters; (b) a historical or replayed fundamental and flow source in Xynthex (new ADR) | (a) |
| X11 | Cross-venue legs | arbitrage-rs#4 vs Xynthex being a single venue | (a) cross-venue stays outside Xynthex v1, and multi-leg within the venue is in scope; (b) multiple Xynthex venues (a vision change) | (a) |
| X13 | Delivery and non-European settlement | market-maker-rs#94, #97 vs ADR 0002 | (a) Xynthex v1 stays cash-settled European at the index TWAP, and the libraries keep other styles for real-venue work; (b) amend ADR 0002 | (a) |
| X14 | A venue function sourced from a sibling crate that bypasses the CORE or ECON rules | market-maker-rs#80, #82 (tie-break, own RNG); margin-rs#2, #3, #4 (ledger, gate, stress overwriting marks); arbitrage-rs#3 (funding convention) | Adoption is compatible only if the crate meets the rule cited in its row: CORE 2.2 order, CORE 6 streams, ECON 10 journal, ECON 11.2 admission, ECON 15 funding, and marks never overwritten | state these as acceptance criteria in any adoption issue |

### 5.3 Naming

| Id | Item | Recommendation |
|---|---|---|
| X12 | Milestone names: the backlog's M0 to M5 are not Xynthex's | prefix `BL-` and `X-` in cross-references |

## 6. To fill in when the local backlog is readable

- Compare the local `backlog.json` and `MIGRATION.md` with the 52
  published issues, looking for:
  - ids or children not published;
  - changed dependencies;
  - text that differs from what was published.
- Read the milestone READMEs for scope statements that this crosswalk
  inferred from issue bodies only.
- Confirm that no local-only issue covers a section 3 proposal before
  anything is filed.
