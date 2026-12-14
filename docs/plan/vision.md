# Xynthex: vision and scope (v2)

Status: accepted by consensus (MR !2); amended by later MRs.
v2 folds in REVIEWER's 9 objections on v1. Inventory findings
(docs/design/inventory/) may amend it.

## 1. Purpose

Xynthex is a synthetic, multi-instrument exchange on one underlying, built as
a laboratory for:

1. testing market making theory, algorithms and strategies across spot,
   futures, perpetual swaps and options, including cross-product hedging
   (an options MM hedging delta in spot or futures);
2. arbitrage between related instruments, run by bots that keep prices
   consistent;
3. research and papers on AI and reinforcement learning applied to day to day
   market making.

## 2. Instrument set (one underlying)

| Product | Count | Notes |
|---|---|---|
| Spot | 1 | reference book, source of the index (section 4.6) |
| Dated futures | 4 to 5 | staggered expiries, settlement per ADR 0002 |
| Perpetual swap | 1 | periodic funding from premium vs index |
| Option chains | 7 to 8 expiries | calls and puts, strike grid per expiry; on spot per ADR 0004 |

Rough size: 8 chains x ~40 strikes x 2 ≈ 640 option books + 7 linear books.

## 3. Participants

- Market makers (market-maker-rs strategies), single and multi-product.
- Delta and vega hedgers.
- Arbitrageurs (arbitrage-rs): cash and carry, calendar, perp basis vs funding,
  put-call parity, conversion/reversal, box, option vs synthetic future,
  static surface arbitrage.
- Noise traders and informed traders fed by a fundamental price process
  (OptionChain-Simulator or successor), which anchors the system. Whether
  order flow feeds back into the fundamental is a declared run parameter
  (ADR 0006): exogenous runs support price-discovery claims only about the books,
  not about the fundamental.
- RL agents through tessera-rl.
- External participants: humans (frontend) and gateway clients (FIX, SBE).

## 4. Architecture principles

### 4.1 Single sequencer

A discrete-event scheduler owns all ordering. No wall clock and no thread
scheduling in the core. One seeded RNG stream per agent. No iteration over
unordered maps on observable paths. External participants enter only through
the sequencer, and every input is recorded.

### 4.2 Two reproducibility guarantees

1. Tape replay is always exact: replaying a recorded input tape reproduces
   the same output tape hash.
2. Re-simulation (scenario + seed + agent versions) is exact only for runs in
   which every agent is deterministic and in-process. Runs with RL inference
   on non-deterministic hardware, humans or gateway clients are reproducible
   only through their tape.

### 4.3 Clock modes

- As fast as possible (batch research and backtests).
- Lockstep (RL step: the environment advances when the agent acts).
- Paced real time (humans and gateway clients), with a configurable speed
  factor.

### 4.4 Agents and gateway

Internal agents use an in-process API on the simulated clock. Network
protocols live only at the edge: FIX order entry (IronFIX), SBE binary market
data and fast order entry (IronSBE), WS/REST for the frontend.

### 4.5 Clearing and ledger

Matching engines do not hold balances. A clearing/ledger layer owns accounts,
balances, positions, fees, funding cash flows, settlement and realised and
unrealised PnL. Margin (margin-rs) reads from it. Basic accounting is part of
M2.

### 4.6 Reference prices

- Index: from the spot book or from the fundamental process (declared per
  run). Manipulability of the index is a research feature and must be an
  explicit choice.
- Mark price: method declared (for example index + smoothed basis).
- Settlement price: TWAP over a declared window before expiry.
- Used by funding, settlement and liquidation.

### 4.7 Microstructure and lifecycle

Per-agent latency, maker/taker fees and rebates, tick and lot sizes, order
rate limits, all as configuration. Listing, expiry and settlement, series
rolls, perp funding.

### 4.8 Dependencies

Existing repos are dependencies. During development `[patch]` to a git branch
is allowed; the rule is "released before merge": nothing merges to Xynthex
main depending on an unreleased upstream. Requirements written MAJOR.MINOR.
Version line on origin/main (2026-11-01): Option-Chain-OrderBook 74e93ec on orderbook-rs 0.15, pricelevel
0.10 and optionstratlib 0.23. M0 pins this line for Xynthex.

## 5. Repositories

| Repo | Role in Xynthex |
|---|---|
| fauxchange | design reference only, not a dependency (ADR 0001) |
| OrderBook-rs | matching engine per book; Clock trait; recording and replay |
| Option-Chain-OrderBook (+Backend) | option chain books and API |
| OptionChain-Simulator | fundamental price and volatility processes (today precomputed paths; a live process is a gap) |
| OptionStratLib | pricing and greeks; add volatility surface, SVI/SSVI, static arbitrage checks, non-BS IV |
| market-maker-rs | MM strategy formulas and calibration (not an engine) |
| arbitrage-rs (new, MIT) | arbitrage models: relations, detection, execution |
| margin-rs (new, MIT) | risk and margin engine |
| tessera-rl | RL environment (Gymnasium-like, Python bindings) |
| IronFIX, IronSBE | gateway protocols |
| Frontends (existing) | reference only; new frontend from scratch |

## 6. Research outputs

- Scenario library: jump crash, vol spike, funding squeeze, expiry pinning,
  liquidity withdrawal.
- Standard metrics: PnL decomposition (spread, inventory, hedge, funding),
  adverse selection, fill ratio, market efficiency (parity deviation).
- Experiment registry: config, tapes, results and hashes stored together so a
  paper can cite exact runs.

## 7. Milestones and exit criteria

| Milestone | Scope | Exit criteria |
|---|---|---|
| M0 | inventory, decision D1 (fauxchange), version line pinned, Q1 to Q5 answered | inventory MRs merged with consensus; D1 and answers recorded as ADRs |
| M1 | architecture design and ADRs | design merged with consensus; every principle in section 4 mapped to a component |
| M2 | MVP: spot + perp + one option chain + one dated future on its expiry (economics.md decision P1), one MM, one arbitrageur, fundamental process, sequencer, ledger, recording | two runs, one on x86_64 Linux and one on aarch64 macOS, give identical tape hashes; with the arbitrageur on, put-call parity deviation stays within a declared bound; ledger reconciles to zero |
| M3 | full instrument set, lifecycle, reference prices, arbitrage-rs and margin-rs v0.1 | expiry and funding cycles run end to end; target throughput reached (section 8) |
| M4 | gateway (FIX, SBE, WS) and new frontend | paced real-time mode; an external FIX client trades; frontend shows all books |
| M5 | tessera-rl environment, scenarios, metrics, experiment registry | an RL agent trains in lockstep mode; a scenario run is reproduced from the registry |
| M6 | tessera-rl 0.3 (XM5-15 carried), full RL environment (PettingZoo, Gymnasium, an options quoting agent), live fundamental with ADR 0006 feedback as a run parameter, the ADR 0007 admission remedy, the reference benchmark, open debt (xynthex#1, #2, the `ReduceOnly` reason) | a multi-agent RL agent trains against the live process and beats the market-maker-rs baseline on the benchmark by a declared margin; the result reproduces from the registry on x86_64 Linux and aarch64 macOS; N is met on x86_64 |

The v1 roadmap ended at M5. M6 is the first milestone past it, accepted
by the owner on 2026-11-18; its plan is `docs/plan/x-m6.md`.

### M1 requirements carried from the vision review

1. Tape and manifest format and the replay oracle: binary and dependency
   versions, initial config, clock, ids and canonical serialization. Replay
   refuses incompatible tapes; transport timestamps are excluded.
2. M2 needs a minimal index and mark and a funding and collateral contract
   for spot, perp and parity, even though full lifecycle and margin-rs land
   in M3.

## 8. Performance target

Full instrument set (647 books) with the B4 agents (one options market
maker quoting both sides of every series, the linear makers, 50 noise
traders, the parity arbitrageur): target of at least N = 0.5 simulated
seconds per wall second in as-fast-as-possible mode, fixed by ADR 0018
from B4 on the slower reference machine (x86_64, median 1.444;
aarch64 2.882) after the admission aggregates of XM6-15. The full
set runs above real time on the x86_64 reference host.
Basis: ADR 0018, which supersedes ADR 0007 (N = 0.2, XM3-19, accepted
by the owner on 2026-11-12). Amendment of XM6-16.

## 9. Out of scope (v1)

Multiple underlyings, real exchange connectivity, real money, regulatory
reporting.

## 10. Former open questions (closed in M0)

1. Settlement: ADR 0002.
2. Conventions: ADR 0003.
3. Options underlying: ADR 0004.
4. Stack: ADR 0005.
5. Fundamental feedback: ADR 0006.
