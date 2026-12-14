# X-M3 plan: the full venue

Status: exited 2026-11-12 by owner decision (section 8). Exit gate items
1 to 5 and 7 (section 6) hold on the merged code, with R-M3 under the D4
fallback rule `xynthex-m2/1`. Item 6's figure is now measured on the
merged code on the slower reference machine (x86_64): the full B4 at
b650b85 (2026-11-12) gives a median of 0.655, with the same tape hashes
as at 8978ed4. Its idle-host condition was not met (no round was quiet;
ADR 0007). N = 0.2 holds with a wide margin (median 0.655 against the
reopen threshold of 0.4, section 8). The
scenario rule's admission remedy and the third liquidation variant are
carried to X-M4 as its first slice, XM4-00.

This plan is built from vision sections 7 and 8, `docs/plan/x-m2.md` (sections
1.2, 4, 5 and 6), `docs/design/core-sequencer.md` (CORE),
`docs/design/economics.md` (ECON), `docs/design/bench-1.md`,
`docs/design/backlog-crosswalk.md` and ADRs 0002 to 0004, 0006 and 0008
to 0013. Milestones use the prefixes of ADR 0013. X-M2 is merged
(`56a7084`).

The design documents leave several X-M3 mechanisms open (section 7).
This plan does not fill them in: each one has a design slice in section
3.1 that merges with consensus before the code that needs it.

Updated 2026-11-10 for ADR 0014 (XM3-04): D1 to D6 are decided, and the
risk rows of sections 1.1, 3.1, 3.3, 5, 6 and 7 follow that ADR.

## 1. Scope

From vision section 7: the full instrument set, lifecycle, reference
prices, arbitrage-rs and margin-rs v0.1. Exit: expiry and funding cycles
run end to end, and the target throughput of vision section 8 is
reached.

- **Instruments:** XYZ spot, the perpetual, the 5 dated futures and the 8
  option chains of ECON 3.6, 647 books at `t_0` (vision 2).
- **Lifecycle:** rolls, so the expiry counts stay constant (ECON 3.6, 3.8,
  9 step 6), strike refresh (ECON 3.9) and the release of expired state
  (ECON 3.10).
- **Risk:** liquidation, the insurance fund, auto-deleveraging and
  portfolio margin (ECON 11; ADR 0014).
- **Participants:** the agent set of benchmark B4 (CORE 14) and the
  arbitrage relation set of ADR 0004 (N-AR1).
- **Performance:** benchmark B4, ADR 0007 and the target N (CORE 14).

### 1.1 Built in X-M3

| Area | Source | Content |
|---|---|---|
| Full listing | ECON 3.1, 3.5 to 3.7, 3.9; vision 2 | the expiry grid as instruments at `t_0`, with `lifecycle.listing = grid`: 8 chains, 5 futures with `E_fut ⊆ E_opt`, the strike grid per expiry, ids in the ECON 3.1 order, on the run calendar of ECON 3.7. `expiry_grid` exists in `xynthex-core::lifecycle` (XM2-13); its futures rule changes to ECON 3.6 (5, never fewer), and listing the grid in full is new |
| Rolls | ECON 3.8 to 3.10, 9 step 6; CORE 2.2 sub-step 2.7 and rules 5, 8 and 9 | at each settlement the grid moves to that instant: one new option expiry, found by the cascade of ECON 3.8, and one new future when a future settled, with seed marks; strike refresh (ECON 3.9); release of the expired state (ECON 3.10). `lifecycle.rs` states "Rolls (step 6) are M3" |
| Reference prices | ECON 5, 6.3, 6.6, 6.7; CORE 8.5 | forward rules 1 to 3 across several futures and under rolls; `option_mark_interval` (ECON 5); the `book` volatility source and the core IV, subject to D10 |
| Liquidation | ADR 0014 sections 2 to 4; CORE 2.2, 8.3.4; ECON 11.4 | core sub-step 2.9: the trigger from the 2.8 collateral view, the `in_liquidation` flag, the cancellation of resting orders, the spot sale of the account's XYZ, and the execution of the margin-rs plan with no latency |
| Insurance fund and auto-deleveraging | ADR 0014 sections 4 and 5; ECON 10.1, 10.2, 10.5, 11.4 | in the core ledger, not in margin-rs: the `INSURANCE` account funded by a declared endowment at `t_0`, the draw (cause `InsuranceDraw`), the earmark, and auto-deleveraging (cause `Adl`) when the fund is exhausted. There is no socialised loss |
| Margin | ADR 0014 section 6; ECON 11.1, 11.2; ADR 0008, 0009; N-MG1; margin-rs#5, #6 | margin-rs reads `CollateralView` with positions and reservations at the same `seq`; the scenario portfolio rule is the admission rule (D4), with the ECON 11.2 per-position rule as the recorded fallback |
| Agents | CORE 14 (B4); vision 3 | one options MM on all series, linear MMs, Poisson noise traders, in `xynthex-agents` |
| Arbitrage | ADR 0004; N-AR1 | the relations beyond parity: option versus synthetic future, cash and carry, perp basis versus funding, calendar, box |
| Performance | vision 8; CORE 14; bench-1 6 to 9 | the R-FULL scenario, B4 and its sweeps on both reference machines, ADR 0007, the amendment of vision 8 |
| Debt from X-M2 | x-m2 6 item 3; bench-1 7, 9.2, 9.3; CORE 10.2, 10.3 | x86_64 bench figures, B5 on a quiet host, `xynthex replay` for every run directory, ledger evidence from agent-driven flow |

### 1.2 Not in X-M3

- **Clock modes:** paced real time (X-M4) and lockstep (X-M5).
- **Edge and frontend:** the gateway, FIX, SBE, WebSocket and the
  frontend (X-M4). UP-9 stays X-M4.
- **RL, metrics and the experiment registry:** X-M5 (vision 7, ADR 0010
  X9, ADR 0011).
- **Excluded from v1:** inverse contracts, real L3 data, cross-venue
  legs, delivery and non-European settlement (ADR 0012); spot borrow
  (ECON 3.2); per-account fee tiers (ECON 10.4); a rate schedule (ECON
  13); periodic variation margin (ECON 16).
- **Not assigned by the design:** delta and vega hedgers and informed
  traders (vision 3) have no milestone in the vision, CORE or ECON. D12
  proposes X-M5. XYZ collateral haircuts are in the ECON 11.3 list with
  no milestone: D6.

## 2. Repository layout changes

No new crate is planned. The seven crates of x-m2 section 2 stay, with
these changes:

| Crate | Change | Rules |
|---|---|---|
| `xynthex-core` | `lifecycle`: full listing, rolls, strike refresh. `reference`: `option_mark_interval`, the `book` source (D10). New module for liquidation (sub-step 2.9); `ledger`: the insurance fund, its earmarks, the draws and the auto-deleveraging postings; margin-rs becomes a direct dependency (ADR 0014, D3) | core rules (CORE 2.4); the liquidation sub-step follows CORE 2.2 and 8.3.4 as amended by XM3-04 |
| `xynthex-types` | the symbol date of a dated spec comes from the run calendar (ECON 3.7), not from the UTC date of the expiry instant; equal on the real calendar | ECON 3.1; the R-M2 goldens are unchanged |
| `xynthex-kernels` | the core IV iteration (D10 b, XM3-05) | CORE 8.5: fixed seed, Newton on the `libm` vega, bisection fallback, fixed tolerance and cap; ECON 8.3 requirement 2: golden-tested as a whole on both targets |
| `xynthex-agents` | linear MMs, the full-chain options MM, Poisson noise traders (today `xynthex-scenarios::noise` is a single-instrument noise trader), the relation arbitrageur | `CrossPlatform` tier; the rule of x-m2 section 5 for agent dependencies |
| `xynthex-tape` and `xynthex-scenarios::run_files` | the initial config, agents and fundamental blocks of the manifest become typed (today the config block is debug text and the other two are empty) | CORE 10.2, 10.3 |
| `xynthex-scenarios` | R-FULL (B4), R-M3 and its two liquidation variants (section 6 item 5), `examples/b4`, the X-M3 gate harness | test only |

**Rule for margin-rs code in the core.** Any margin-rs function the core
calls (the liquidation plan, or admission under crosswalk X3 option b)
meets CORE 2.4 and ADR 0013, comes from a published release (vision
4.8), joins the core set of CORE 10.2, and has its version and
configuration pinned in the manifest (ADR 0008). D3 is decided (ADR
0014): margin-rs is a direct dependency of `xynthex-core`, with no
adapter crate.

## 3. Slices

Every slice is one MR with the consensus of the reviewers the owner
names, signed commits and `make pre-push` clean. Today the reviewer is
REVIEWER alone (owner decision during X-M2); REVIEWER-2 joins when it
is available again. Sizes: **S** is one component and its
focused fixtures; **M** is one bounded vertical slice. IMP-01 is
IMPLEMENTER-01 and IMP-02 is IMPLEMENTER-02. A design slice
is a document MR (a CORE or ECON amendment, or an ADR) and has no code.

### 3.1 Design and inherited debt

| Id | Size | Owner | Slice | Depends on | Acceptance |
|---|---|---|---|---|---|
| XM3-01 | S | IMP-01 | `xynthex replay` on every run directory: a typed initial config in the manifest, and the agents and fundamental blocks filled | none | CORE 10.3 step 2: the command builds the core from the manifest, not from `Rm2Config::short(seed)`; `tests/replay_cmd.rs` replays a `golden_rm2_tiny` directory to its stored output hash; a directory whose config block is altered is refused with a typed error; CORE 10.2 groups "Initial config", "Agents" and "Fundamental" are present and enter the manifest hash |
| XM3-02 | S | IMP-01 | BENCH-1 on x86_64 Linux, and B5 on quiet hosts | none | bench-1 section 7 steps 1 to 6: `bench/results/x86_64-linux-<host>-<date>.md` with the system record, the pinned `--quick` hashes equal, differences above 30 % listed; B5 (`--example b5`, 5 rounds) on an idle host of each reference type replaces the bench-1 9.3 indication as the regression baseline |
| XM3-03 | S | IMP-01 | Design: full listing, calendar, rolls and strike refresh (CORE and ECON amendment) | none | fixes what ECON 3.5, 3.6 and 9 step 6 leave open: the rule a deduplicated date belongs to when it rolls, the futures roll, the number of futures (D8), ids and mark order after a roll (CORE 2.2 rule 5), the strike generator and refresh (D9), the gate calendar (D7), when the state of an expired instrument is released, and the quote presence window `W_list` of section 6.1 |
| XM3-04 | M | IMP-02 | Design: liquidation, insurance fund, auto-deleveraging and the margin model: ADR 0014, with the CORE 2.2 and ECON amendments it lists. **Done:** ADR 0014 is merged, and the amendments of its Consequences table (CORE 2.2, 8.3, 10.2; ECON 2.2, 10, 11, 14; ADR 0008, 0009; this plan) are the second MR of the slice | none | decides D1 to D6; states the trigger, the plan interface, the journal causes added to ECON 10.2 and the rule that funds `INSURANCE`; amends CORE 2.2 rule 2 and "samples see the books before `t`" (ADR 0009 consequences); lists the ADR 0013 rows each adopted margin-rs function must meet |
| XM3-05 | S | IMP-01 | Design: the `book` volatility source and the core IV | none | decides D10; if kept, specifies the solver of CORE 8.5, the smoothing and validity of per-strike IV, the interpolation in total variance and the static-arbitrage checks (ECON 6.6), and the fallback to `fundamental` |

### 3.2 Full set and lifecycle

| Id | Size | Owner | Slice | Depends on | Acceptance |
|---|---|---|---|---|---|
| XM3-06 | M | IMP-01 | Full listing at `t_0` | 03 | the required tests of ECON 3.8 "XM3-06" and 3.9. ECON 3.6: 8 distinct option expiries and 5 futures on every start instant, `E_fut ⊆ E_opt` checked at validation; ECON 3.7: the calendar and its rejections, the symbol date from the calendar; ECON 3.9: the strike grid per expiry with the three spacings, integer strikes; ECON 3.1: ids in listing order; every listed instrument has a seed mark (ECON 5.1) and a tradable book from `t_0 + 1 ns` (CORE 2.2 rule 8); fixtures for starts at 07:59 (`min_listing_lead`) and before a date shared by three rules; `lifecycle.listing = declared` keeps the R-M2 goldens |
| XM3-07 | M | IMP-01 | Rolls and strike refresh in sub-step 2.7 | 06 | the required tests of ECON 3.8 "XM3-07", 3.9, 3.10 and 3.11. After each settlement the listed expiries equal the grid at that instant (ECON 3.8): one new option expiry, one new future exactly when a future settled, counts constant, in a property test over start instants; the same rule sequence on the real and the compressed calendar; later listings take the next ids in the CORE 2.2 rule 9 order and marks still run by kind (rule 5); settlement before listings (rule 4); replay equals live across a roll and a refresh; refresh only adds strikes (ECON 3.9); the run reports the number of series added by refresh, and the R-M3 golden asserts an upper bound on it; expired state is released (ECON 3.10), with the OCOB expiration `remove` either shown by a test to read no clock or never called |
| XM3-08 | S | IMP-01 | Reference prices on the full set | 06, 07 | ECON 6.3 "Rules under rolls": every chain's forward rule is recorded, and the rule of an expiry changes as designed when a future lists or settles; the required tests (a) and (b) of ECON 6.3 hold on the full grid; `option_mark_interval` (ECON 5) is a run parameter; a run with `index.source = spot_book` (ECON 4) passes the golden test |
| XM3-09 | M | IMP-02 | The `book` volatility source and the core IV | 05, 08 | ECON 6.6.1 to 6.6.6 and CORE 8.5 as XM3-05 specifies; the required tests of ECON 6.6.7, among them the solver path golden bit for bit on both targets (ECON 8.3 requirement 2); ADR 0013 row "Marks"; OptionStratLib as a dev-dependency oracle only. Not part of the exit gate, which runs `vol_source = fundamental` (section 4) Built (XM3-09): `vol_source` and `book_vol.*` are `ReferenceParams` fields, `fundamental` by default and outside the pinned R-M2 constants; the manifest fields land with config schema 5 (XM3-13) or with the R-M3 and R-FULL run files (XM3-20), whichever is first, and until then `write_run` refuses a run with `vol_source = book`. ECON 6.6.7 test 9 (a book golden through run files) and the manifest half of test 10 (the parameters entering the manifest hash) wait for those fields; the core golden of book marks and the per-expiry records cover the path meanwhile |

### 3.3 Risk

| Id | Size | Owner | Slice | Depends on | Acceptance |
|---|---|---|---|---|---|
| XM3-10 | M | IMP-02 | The margin-rs read interface (N-MG1): the view and the adapter | 04, a margin-rs release with N-MG1 | ADR 0014 sections 4 (determinism) and 6 (N-MG1), and the XM3-10 row of its tests table (section 7). The core exports `CollateralView` with `im`, `mm`, `state` and `debt`, and a positions and reservations view at the same `seq` (ECON 11.1); the adapter turns integers into `Decimal` exactly and writes ids as fixed-width decimal strings; margin-rs never writes balances (ADR 0009); margin-rs `linear-im/1` and the core agree per position at the default rates (ECON 2.2 rule 6); margin-rs is a crates.io release, never a git dependency, because the core set pins a `Cargo.lock` checksum (CORE 10.2) Built (XM3-10) against margin-rs 0.2.0 from crates.io, a direct dependency of `xynthex-core` and in the core set of the fingerprint with `thiserror`: `Venue::margin_view` (the collateral view, the positions with marks and basis, and the resting orders after one input) and `xynthex-core::margin_view` (fixed-width ids, the exposure adapter, `linear-im/1`). The margin-rs view type of N-MG1 is not in 0.2.0; the core keeps its own and the gap is with the owner |
| XM3-11a | M | IMP-01 | Liquidation in the core, sub-step 2.9, for linear positions: trigger, `in_liquidation`, phase 1 cancels, the spot sale, the margin-rs 0.2.0 plan of the futures and perps and its execution | 04, 10 | ADR 0014 sections 2 to 4 up to the plan. `liq.*` is `Option<LiquidationParams>` on the run config: `None` keeps the M2 behaviour and every golden, and `write_run` refuses `Some` until config schema 5 (XM3-13). 2.8 emits the due list (`VenueOutput::Liquidation(Due)`) and the hosts reserve `(t, 2, 9)` on it; 2.9 cancels by account, instrument and order id with reason `Liquidation`, then per account: `Started` with the reassessed view, the spot sale (an IOC within `liq.max_slippage` of `I_t`, sized from the visible bids net of the maximum fee per lot), the `linear-im/1` plan over the visible liquidity within the cap, only Active instruments offered, each reduce intent checked (instrument offered, closing side, size at most the position, limit within the cap, on the grids) and sent as a privileged IOC, and `Ended` with `Recovered`, `Open`, `Uncovered` or `PlanUnavailable`. An option position gets `PlanUnavailable` (no option plan in margin-rs 0.2.0) and stays in liquidation; a margin-rs error or an intent that is not reduce-only is `Fatal`. Execution indices continue across the step's orders. The replay oracle raises `ReplayError::Liquidation` unless a 2.9 input follows exactly a due list of the same `t` |
| XM3-11b | M | IMP-01 | The rest of XM3-11: the option plan, the loss budget and the per-instrument fee, under the margin-rs release with N-MG2 | 11a, a margin-rs release with the plan of N-MG2 | ADR 0014 sections 2 to 4 up to the plan (step 4), and the XM3-11 row of its tests table (section 7); CORE 2.2, 8.3 and 8.3.4 as amended. The trigger reads the 2.8 view; orders are privileged IOC limits within `liq.max_slippage`; partial fills are allowed and unfilled size stays open; an invalid plan is `Fatal`; every step is a taped output (`LiquidationDue`, `LiquidationStarted`, `LiquidationPlan`, `LiquidationEnded`); the ledger reconciles to zero after the input (ECON 10.1); replay equals live across a liquidation; the amended CORE 2.2 rule 2 has a property test (CORE 9 item 13); a 2.9 input appears if and only if the 2.8 input of the same `t` emitted `LiquidationDue`, otherwise replay raises a typed error (CORE 7.2, 10.3) Built on margin-rs 0.3.1 (ADR 0014 section 4, XM3-11b amendment): options enter the plan under the core rule `xynthex-m2/1` (an `AccountMargin` over the ledger's own position margins), bisected as monotone; per-instrument taker fees; `B` the free fund; a search-budget failure is `PlanUnavailable`, never `Fatal`; ADL closes options paid in full as premiums, and the residual counts option values. |
| XM3-12 | M | IMP-01 | Insurance fund and auto-deleveraging, in the core ledger | 04, 11 | ADR 0014 section 4 (step 5, the insurance fund and the earmark) and section 5, and the XM3-12 row of its tests table (section 7); ECON 10.1, 10.2, 10.5 and 11.4. The residual deficit leaves `debt` and the CCP shortfall only through journal entries with causes `InsuranceDraw` and `Adl`; the fund is endowed at `t_0`; rounding follows ECON 2.2 rule 4 as extended; outputs `InsuranceEarmark` and `AdlClose`. This slice is core work: N-MG2 covers the plan only. Before any code it fixes the taped order inside step 5 (CORE 8.3.4; suggested: the `AutoDeleverage` cancels, `AdlClose`, the `Adl` postings, the draw, `InsuranceEarmark`, `LiquidationEnded`) Built for linear positions on top of XM3-11a: `FundParams` (`insurance.endowment_usdc`, `adl.max_shift`) is optional on the run config and refused by `write_run` until schema 5; ledger inputs `InsuranceEndowment`, `InsuranceDraw` and `Adl`, causes `InsuranceDraw` and `Adl`, refs `Adl` and `Account`; the residual of step 5, the earmark, the ranking by exact cross products, the allocation with partial closes, closes at the mark against bankrupt counterparties, `Y'` with the cap, the top-up and the draw; the taped order fixed in CORE 8.3.4; `CoreOutput::AdlClose` per side, routed by account to its agent, replaces the agents' `Position` stand-ins; outcomes `ClosedCovered` and `ClosedByAdl`. Options in ADL wait for the option plan (XM3-11b) |
| XM3-13 | M | IMP-01 | The X-M3 margin rule (D4): the scenario portfolio rule | 04, 10, the margin-rs release that carries the rule | ADR 0014 section 6 and the XM3-13 row of its tests table (section 7); ECON 11.2 and 2.2 rule 7. The rule has its own identifier and version (`margin.rule`); the pre-trade check stays in the core, deterministic and taped (ADR 0008); the ECON 11.2 required test is restated for the rule; the margin-rs version and checksum, the grids and the floors are in the manifest (CORE 10.2). It assigns a `RuleId` to the M2 per-position rule, for the D4 fallback. The config schema version goes up: a manifest of the earlier version means the M2 per-position rule with no liquidation, so the X-M2 goldens keep their hashes (CORE 10.2). If the release misses ADR 0013 in time, the D4 fallback applies and this plan records the deferral Built (XM3-13) on margin-rs 0.3.1: `xynthex-scenario-pm/1` is computed by margin-rs `scenario-pm/2` (`scenario-pm/1` does not match ADR 0014); the core computes the scenario values (`ReferenceEngine::scenario_values`, at each option mark under the rule) and uses the rule in the 2.8 view, the pre-trade admission with every resting order, and the 2.9 plan. Config schema 5 records `margin.rule` with the margin-rs version and checksum, `pm.*`, `liq.*`, `insurance.endowment_usdc` and `adl.max_shift`; schema 2 to 4 manifests read as `xynthex-m2/1` with no liquidation and no fund. Left for XM3-20: the `book` volatility fields and the relation arbitrageur's agents record, which `write_run` still refuses, and the R-FULL run fields. Open question for an ADR amendment: a post-fill collateral check (see the XM3-13 MR) |
| XM3-13b | S | IMP-02 | The admission bound and the risk-reducing exception under the scenario rule (ADR 0014 section 6 amended) | 13 | `D_adm`, the collateral the fills lose at their limits, bounds the admission figure from below; an order is risk-reducing under the rule only when, filled alone, it does not raise requirement minus collateral; `PmParams` refuses grids or rates where `mm` could exceed `im`; a manifest pinning another margin-rs is a typed refusal. Rule id unchanged (`xynthex-scenario-pm/1`): no run directory under the XM3-13 bound exists. Tests: the three probes of the !79 review refused, brute force against post-fill collateral, a plain reduction in any state, a hand-checked figure with `lot = 0.01` and `M = 0.1`, a hedged book liquidated with replay equal to live. Blocks XM3-20 |
| XM3-13c | | | Moved to X-M4 as XM4-00 (owner decision 2026-11-12) | | see `docs/plan/x-m4.md` section 3.0 |

### 3.4 Agents

| Id | Size | Owner | Slice | Depends on | Acceptance |
|---|---|---|---|---|---|
| XM3-14 | S | IMP-02 | Poisson noise traders in `xynthex-agents` | none | CORE 14 B4: 50 traders; arrivals drawn on each agent's `AGENT` stream with the `libm` distributions (CORE 6); stream independence (CORE 9 item 7); `CrossPlatform` golden on both targets |
| XM3-15 | M | IMP-02 | Linear market makers on spot, the perpetual and the futures | 06 | CORE 14 B4: one per linear book; section 6.1 quote presence; survives a roll (quotes the replacement future after its listing delivery); handles an `AdlClose` and an `AutoDeleverage` cancel (ADR 0014); `CrossPlatform` |
| XM3-16 | M | IMP-02 | Options market maker on every series | 06, 07 | CORE 14 B4: both sides of all series, requote on a fundamental move beyond a declared threshold and at least every 1 s; prices through the core `b76`, read-only (x-m2 3.6); section 6.1 quote presence per chain; survives expiry and roll; handles an `AdlClose` and an `AutoDeleverage` cancel (ADR 0014); `CrossPlatform` |
| XM3-17a-1 | M | IMP-02 | N-AR1 linear relations in arbitrage-rs: cash and carry, perp basis versus funding, calendar | none in Xynthex | PRs in arbitrage-rs; values in, exact `Decimal`, no `std` transcendentals, no `HashMap` iteration (x-m2 3.6); fees and multipliers per ECON 10.4 and 12; funding is the venue's (ADR 0013 row "Funding"); a fixture per relation with hand-checked edges |
| XM3-17a-2 | M | IMP-02 | N-AR1 option relations in arbitrage-rs: option versus synthetic future, box | 17a-1 | as 17a-1; packages in whole contracts on every leg, extending the three-leg plan of XM2-17a-2 |
| XM3-17-1 | M | IMP-02 | Relation arbitrageur, part 1: the agent in `xynthex-agents` and its opt-in in R-M2 | 15, 16, 17a-2, the arbitrage-rs release that contains 17a-1 and 17a-2 | ADR 0004 relation set, participant side only (ADR 0013): it reads only its own reports, public market data (tops, listings, settlements) and published `D(t, T)`, index and funding. `relation_arb::RelationArbitrageur` on arbitrage-rs 0.3.4, beside the unchanged XM2-17 arbitrageur (the TWAP-consistent parity stays): cash and carry, perpetual basis versus the published funding, calendar (future/future and perpetual/future), synthetic against the perpetual, box; carry from the published `D(t, T)`. Rolls: listings and settlements from the host, no dated leg within the deadline of its expiry, the replacement trades after its listing. Completed packages are held; an `AdlClose` (from the packages of the closed side, oldest first, never past flat; lots or a position it cannot reconcile are recorded as a gap that stops new packages) or a settled leg drops a working plan and brings the package back to its matched size, the excess unwound at market, retried at most `unwind_retries` times, then stuck (no new package). Records and executions per relation. Calendar and rolls unit-tested with synthetic events. Opt-in in R-M2 (`Rm2Config::relation_arb`, default `None`, refused by `write_run` until schema 5); replay equals live with it on; goldens unchanged |
| XM3-17-2 | S | IMP-02 | Relation arbitrageur, part 2: the grid host and the gate report | 17-1, 18 | the agent hosted in R-FULL (`RFullConfig::relation_arb`, default `None`; `allow_roll` lets a run cross an expiry, off in B4) and on the R-M3 grid harness: listings, settlements, published funding, feed tops and `D(t, T)` of each listed expiry, its reports; `scan_interval` bounds its evaluations on a full listing. Replay equals live across the R-M3 rolls with it trading (calendar executed, held legs settled, replacements in its universe, trading after the last roll). `gate::RelationReport` (started, executed and leg removed per relation, gaps, stuck) on `RFullRun` and `Rm2Run` for XM3-20. B4 and the goldens unchanged |
| XM3-17-3 | S | IMP-02 | Relation arbitrageur, part 3: price tolerance, so it executes in R-FULL | 17-2 | diagnosis: in 10 s of R-FULL every package had one leg's IOC refused; the top held the package's lots but had moved 2 to 17 ticks against the order in the about 5 ms of inbound latency (staleness, not size). `RelArbParams::slippage` per leg kind, default 0 (behaviour and goldens unchanged): each IOC at the top moved k ticks against the agent, the edge evaluated at those worst prices against `tau`; no depth sizing. In R-FULL no candidate has a non-negative net at the top (the best, the nearest futures' calendar, about -0.05 USDC per 0.1 XYZ package), so at `tau >= 0` it correctly does not trade (tested); a mechanism test at a negative `tau` with 20 ticks executes every package, ends with nothing stuck and no gap, replay equal to live. Needed by 20 |

### 3.5 Performance and exit

| Id | Size | Owner | Slice | Depends on | Acceptance |
|---|---|---|---|---|---|
| XM3-18 | M | IMP-01 | The R-FULL scenario and the B4 harness | 01, 06, 07, 08, 14, 15, 16 | CORE 14 B4: the instrument and agent set, a 100 ms fundamental, 1 simulated hour after a 5 minute warm-up; metrics: sim-s per wall-s, inputs/s, outputs/s, peak RSS, tape bytes per sim-s; the sweeps of CORE 14; replay equals live on a shortened R-FULL; the host wakes each noise trader exactly at `next_arrival()`, and R-FULL and the gate assert `late == 0`; a run never gives a noise trader of `xynthex-agents` and one of `xynthex-scenarios::noise` the same `AgentId` (validated); B4 reports rejections separately from accepted orders |
| XM3-18b | M | IMP-01 | Incremental reservation margin in the ledger, the remedy of the B4 bottleneck | 18 | The XM3-18 profile of B4 puts about 88 % of the time in pre-trade admission (`risk::Gate::check`, `Ledger::pre_trade`, `margins`), whose cost is linear in the account's resting orders with exact wide arithmetic: the options maker holds about 1280 quotes and requotes them every second. The ledger keeps the reservation aggregates per account and instrument up to date on every accept, fill, cancel and replace, so admission reads them instead of recomputing. Acceptance: the same exact results bit for bit (every golden and tape hash unchanged); a property test that the incremental figure equals the full recomputation after random order sequences (accepts, partial fills, cancels, replaces, expiries); B4 rerun on the shortened R-FULL showing the gain. Built as memoisation of the pure exact terms (cash, maximum fee, position value and margin under the M2 rule), not as aggregates. It does not carry over to XM3-13: the scenario rule has terms of its own, so XM3-13 measures its admission cost and decides whether it needs a remedy |
| XM3-16b | S | IMP-02 | Maker requote timer and resting depth, for the B4 sweeps | 15, 16, 18 | bench-1 section 11: the options maker read its interval only at mark deliveries (1 s), and the makers rested one level a side. A host-fed `OmmEvent::Timer` at `next_requote()` makes an interval below the mark interval effective; R-FULL arms it only below 1 s (host rule 6), so B4 at 1 s is unchanged. `with_refresh` replaces every resting order at each requote, changed or not: the cancel and replace traffic CORE 14 counts for the interval sweep (both sides of every series at every requote); off by default. A `Ladder` (levels a side, ticks apart) on the options and linear makers, one level by default; level `i` is quoted only while `i + 1` fills keep the position within the limit. Defaults keep every golden; `CrossPlatform` |
| XM3-19 | S | IMP-01 | B4 on both reference machines, ADR 0007, vision 8 amendment | 02, 16b, 18, 18b | CORE 14 method (release, pinned toolchain, idle machine, 5 rounds, median with p10 and p90) on x86_64 Linux and aarch64 macOS; results under `bench/results/`; ADR 0007 fixes N by the CORE 14 rule and D11; if B4 is below 1, the ADR names the bottleneck and the remedy (UP-8, replicas or strikes); vision section 8 amended in the same MR; the CORE 14 B4 amendment states the noise traders' instrument set (linear only or the option series too), mean gap, sizes and order type, since they fix the load N is measured on |
| XM3-20 | M | IMP-01 and IMP-02 | R-M3, its goldens, the two liquidation variants and the exit gate | 01 to 19 | section 6. Split in four MRs (20a to 20d): 20a, config schema 6, records `option_mark.vol_source` with `book_vol.*` in the initial config and the relation arbitrageur's parameters in the agents block, so `write_run` no longer refuses them (ECON 6.6.7 tests 9 and 10 can now go through run files); schema 2 to 5 manifests still replay. 20b R-M3 and the R-FULL run files with gate items 1 to 4. Built (20b): R-M3 is `RFullConfig::rm3`, the R-FULL host on a declared compressed calendar: a day of 9 s from 2027-03-23 for 40 days, so the quarterly and March monthly 2027-03-26 and the monthly 2027-04-30 settle and roll; expiries at 3 s (08:00 compressed), a 2 s TWAP window and listing lead, funding every 3 s (8 compressed hours) with a premium sample every second, strike refresh once a day. The load departs from B4 on purpose, because R-M3 is a correctness gate and B4 the load figure: the options maker requotes at least every 5 s, 10 noise traders, the relation arbitrageur at `tau = 0`, no parity arbitrageur. The coordinator's sizing had an 8 s day, where 8 compressed hours is not a whole millisecond; the 9 s day keeps funding at 8 compressed hours. The whole run is a release test, `make gate` (about 67 s after the build on the M4, the run replayed through `xynthex replay` included), run by the `gate` jobs on both targets on every pipeline and failing on a hash that differs from the stored one; `make ci` keeps a 2-day R-M3 written as a run directory and replayed through the command. `tests/rm3.rs` checks items 1 to 4; the real-calendar part of item 1 is the 92-day lifecycle test of XM3-07 (`xynthex-core/tests/roll.rs`). R-FULL and R-M3 have run files (schema ids 4 to 6, version 1) and `xynthex replay` replays them; 20c the two liquidation variants (item 5). Built (20c): `RFullConfig::rm3_liquidation(6, covered)`, R-M3 with liquidation on (`liq.target = Flat`, the default `liq.max_slippage = 0.05`), a declared jump kernel (mean log jump -0.25 at 100,000 jumps a year) and a leveraged account (a resting buy that phase 1 cancels, then 100 perps in ten market orders, with 12,000 USDC). The first variant ends `ClosedCovered` with one `InsuranceDraw` of 5,879.833767 USDC (fund 1,000,000 USDC, 994,120.166233 left), the second `ClosedByAdl`, fully allocated within `adl.max_shift = 0.10`, after a plan stopped by its 1 USDC budget, the whole fund drawn after the closes. Both run under the D4 fallback `xynthex-m2/1` at R-M3's full listing (coordinator decision): under the scenario rule R-M3's admission is about 100 times slower (27 simulated seconds: 2.1 s under M2, 202 s under the scenario rule, release, M4), because each admission evaluates the options maker's about 1,280 quotes over 30 scenarios three times; the remedy is XM4-00 (carried from XM3-13c). The scenario rule's own liquidation coverage is the venue tests of XM3-11b, XM3-13 and XM3-13b. Their goldens and replay through `xynthex replay` are in `make gate`; R-FULL run files go to version 2 (risk record, declared fundamental, leveraged account), version 1 still reads; 20d the relation variant with bounded mispricing, the per-relation report and items 6 and 7. Built (20d): `RFullConfig::rm3_relations`, R-M3's first 3 days (before the near future settles) with every noise trader buying the near future 800 times in 1000 (1 lot) and its maker skewing up to 2 % at 500 lots short (`noise_focus`, R-FULL run files version 3). The book is mispriced: at the end the near future's bid is about 0.25 % above the perpetual's and the second future's asks, above two taker fees. Diagnosed by tracing the agent's evaluations: the package of 0.1 XYZ needs ten near-future contracts, and once the noise flow has taken from the maker's ten-lot quote the near future's top rarely holds them, so every calendar evaluation reported insufficient liquidity on that leg (a scenario sizing matter, not a defect of the agent or arbitrage-rs; `D(t, T)` on the compressed calendar was sane). With a package of 0.02 XYZ the variant's calendar relation, short the near future against a later one, starts 4 packages (seed 7): 2 execute with both legs (short 4 lots of the near future, long 4 of the last future) and 2 sell the near leg, miss the far leg and buy it back at a realised loss (0.0802 and 0.0855 USDC plus fees, the reviewer's figures; `legged_out` in the report; `leg_removed` counts only ADL and settlement removals), so the arbitrageur's cash ends 0.246 USDC lower; the perpetual (1 XYZ lot) and spot (top 0.01 XYZ) legs do not fit the package. R-M3 at `tau = 0` stays at zero with either package. Both reports are in `make gate`, not gated. Item 6 was not measured in 20d: it rested on the ADR 0007 measurement at 8978ed4, before XM3-13; ADR 0007 and N = 0.2 were accepted by the owner on 2026-11-12. Its figure is now measured on the merged code on the slower reference machine (x86_64): the full B4 at b650b85 gives a median of 0.655 (p10 0.633, p90 0.676; ADR 0007 section "Re-measurement on the merged code (b650b85)"); its idle-host condition was not met (no round was quiet), and N = 0.2 holds with a wide margin (0.655 against the 0.4 threshold); the nightly of XM3-21 runs on the M4 only. `tests/exit_gate.rs` checks the ADR against itself (its x86_64 full B4 median of 0.682 is at least the N derived from it), a consistency check, not a measurement; reviewer's evidence at the XM3-20d head: one-minute B4 hashes equal those at 8978ed4, and on an M5 the head is about 3 % slower (2.231 against 2.299). Item 7 is checked on `Cargo.lock`: every package outside the workspace is a crates.io release, margin-rs at 0.3.1 or later. The gate reports the relation arbitrageur's executions per relation at the scenario's real `tau`; zero is a legitimate result in a market quoted around fair, and the mechanism evidence is the R-M3 harness test (XM3-17-2) and the R-FULL mechanism test (XM3-17-3) |
| XM3-21 | S | IMP-01 | Nightly B4 job | 19, 20 | CORE 14: B4 runs nightly after X-M3; a drop of more than 20 % against the ADR 0007 value fails the job; `docs/ci.md` names the runner and how idleness is checked. Built: `nightly:b4-macos-aarch64` on `m4-runner` in a scheduled pipeline with `NIGHTLY_B4=1` (the schedule is set in GitLab), `bench/b4-nightly.sh` against 1.561 with the 20 % band, a drop on a busy or unsampled host only warns (exit 3); no x86_64 nightly (`docs/ci.md`) |

### 3.6 Order and parallelism

An arrow points to the slice that needs the other.

```
01 -> 18
02 -> 19
03 -> 06
04 -> 10, 11, 12, 13
05 -> 09
06 -> 07, 08, 15, 16, 18
07 -> 08, 16, 18
08 -> 09, 18
10 -> 11, 13
11 -> 12
14 -> 18
15 -> 17, 18
16 -> 17, 18
17a-1 -> 17a-2
17a-2 -> 17
18 -> 18b
18b -> 19
19 -> 21
01 to 19 -> 20
20 -> 21
```

IMP-01 follows the runtime spine: 01, 02, 03, 06, 07, 08, 11, 18, 18b, 19,
21. IMP-02 follows the numbers, money and agents spine: 04, 05, 09, 10,
12, 13, 14, 15, 16, 17a-1, 17a-2, 17. Both share 20. The spines meet at
06 (the instruments the agents quote), at 10 and 11 (the view the
liquidation reads) and at 18 (the agents B4 runs).

The three design slices and the two debt slices start at once. B4 (18,
19) needs neither the risk slices nor the relation arbitrageur: CORE 14
lists one parity arbitrageur, which is XM2-17. ADR 0007 is therefore
written before liquidation and the margin rule land, and the gate
measures the merged code against it (D11).

## 4. Upstream issues

The rule is "released before merge" (vision 4.8).

| Id | Status for X-M3 | Fallback used |
|---|---|---|
| U-3 (N-OS2) | not needed: D10 (b) keeps the mark surface in Xynthex (ADR 0010 amended) | `option_mark.vol_source = fundamental` (ECON 6.6), which the gate run uses |
| U-1, U-5 (N-OS4) | not needed | the undiscounted zero-rate path (ECON 6.9); the core IV is Xynthex's (CORE 8.5) |
| UP-3, UP-5, U-2 (N-OS1) | not needed | agents price through the core `b76` |
| U-4 (N-OS3) | not needed | the ECON 6.5 approximation |
| UP-6 | not needed, as in x-m2 section 4 (not blocking in CORE 13) | the router reads touched levels |
| UP-8 | conditional on XM3-19 (CORE 14) | none |
| UP-2, UP-4, U-8, UP-7, UP-10, UP-11, UP-12, U-7, U-9, U-10 | not needed | as in x-m2 section 4 |
| UP-9 | X-M4 | none |
| N-MM4 | not needed | Poisson noise traders (XM3-14) |

## 5. Sibling crates

| Crate | Role in X-M3 | Constraint |
|---|---|---|
| margin-rs | v0.1 (vision 7, ECON 18), as ADR 0014 scopes it: pure functions the core calls. N-MG1: a view type with `im`, `mm`, `state`, `debt`, positions and reservations at one `seq`. N-MG2: the liquidation plan over options and under the scenario rule, with the loss budget and a fee per instrument. The scenario rule, with per-scenario values as input (margin-rs#5, #6). It does not own the insurance fund, the spot sale or auto-deleveraging: those stay in the core ledger (X2 a). `maintenance::assess` is not adopted | a release with N-MG1 before XM3-10 merges; a release with the plan before XM3-11; with the rule before XM3-13. Code that runs in the core meets the rule of section 2. The local checkout (`342b2de`) is 0.1.0 with `publish = false`, no tag and no changelog, so that version number alone is not a release |
| arbitrage-rs | the relation set (XM3-17a-1, 17a-2), used by XM3-17 | a published release containing both before XM3-17 merges: 0.3.4, in `Cargo.lock` from XM3-17-1 |
| market-maker-rs | optional formula modules for XM3-15 and XM3-16 | the agent dependency rule of x-m2 section 5; `xynthex-agents` has no market-maker-rs dependency today |
| OptionStratLib | test oracle for `b76` and, under D10, for the core IV and the surface checks | never a core dependency for pricing (ECON 8.3 requirement 1) |
| tessera-rl | none | X-M5 |

## 6. Exit gate

X-M3 is done when all of the following hold on the merged code. R-M3
is the gate scenario: the full instrument set of XM3-06 on the calendar
D7 decides, the agents of XM3-14 to XM3-17, a fixed seed and duration,
tier `CrossPlatform`, no injected order.

1. **Expiry and funding cycles end to end** (vision 7). On R-M3, every
   expiry rule (daily, weekly, monthly, quarterly) settles and rolls at
   least once, in the sense of ECON 3.8: a date of each class settles,
   and each rule lists a new option expiry. At least one funding instant
   passes. Not vacuous: a
   test like `tests/rm2.rs` asserts that the run contains, from agent
   flow alone, a funding event with non-zero payments, a futures
   settlement and an option exercise on non-zero positions, and a
   listing for each roll; and that the option and futures expiry counts
   after each roll equal the counts at `t_0` (ECON 3.6).
   Limit, under D7 (c): R-M3 runs on a compressed, declared calendar
   (ECON 3.7), and R-FULL runs one simulated hour on the real calendar
   and never rolls (CORE 14). The real calendar is therefore covered by
   a separate test, which is part of this item: the lifecycle alone
   (listing, settlement and roll, no agents and no books traded) is
   stepped over at least one real quarter (92 calendar days) from the
   start instants of ECON 3.8, and asserts the expiry counts, the rule
   each shared date belongs to and the quarterly roll (ECON 3.8,
   examples A and B). The compressed calendar changes only the length
   of a calendar day: the same test runs on it and must give the same
   rule sequence (ECON 3.8).
2. **Identical hashes across architectures.** R-M3 on x86_64 Linux and
   on aarch64 macOS gives the same input and output tape hashes, against
   stored values in both CI jobs (CORE 9 item 3, `docs/ci.md`).
3. **Replay equals live.** For R-M3, its liquidation variants, the
   shortened R-FULL and the four X-M2 goldens, replaying the input tape
   gives the recorded output hash (CORE 9 item 4), through
   `xynthex replay <run-dir>`. `golden_rm2_tiny` is in that set, which
   closes the `ConfigMismatch` debt (XM3-01).
4. **Ledger reconciles to zero, from agent-driven flow.** In every
   currency the sum over all accounts is zero after every input, and the
   journal replayed from the tape equals the final balances (ECON 10.1).
   Not vacuous: the R-M3 journal holds at least one entry of every cause
   of ECON 10.2, the causes XM3-04 added among them (`InsuranceDraw` and
   `Adl`), the liquidation ones
   counted on the variants of item 5. This replaces the injected taker
   flow of x-m2 section 6 item 3.
5. **A liquidation path.** A variant of R-M3 declares in its manifest an
   account and fundamental parameters (the jump kernel of CORE 8.4,
   exogenous by ADR 0006) under
   which the account crosses the trigger. The run shows the full path of
   XM3-04: trigger, cancellation, plan, fills, residual deficit, and its
   cover. There are two declared variants (ADR 0014 section 7). In the
   first the account ends flat with a debt the fund covers
   (`ClosedCovered`). In the second the endowment is too small, so the
   plan stops at its budget and auto-deleveraging runs (`ClosedByAdl`).
   Not vacuous: the test fails unless the account is liquidated, both
   variants carry at least one `InsuranceDraw` entry, and the second
   carries at least one `Adl` entry. Hashes are equal on both
   architectures.
6. **Target throughput** (vision 8). B4 on R-FULL, by the CORE 14
   method, on an idle host of each reference type: the median simulated
   seconds per wall second is at least the N of ADR 0007 on the slower
   machine. ADR 0007 names which reference machine is the slower one,
   so the comparison is fixed in advance. Not vacuous: ADR 0007 is merged before the measurement and
   the gate MR does not change it; the measured run meets section 6.1,
   so idle agents cannot raise the figure; the figures, the commit and
   the system record are stored under `bench/results/` and cited in
   bench-1.
7. **Released dependencies only.** Every core-set and agent crate in
   `Cargo.lock` is a published release, a published margin-rs release
   that contains the rule and the plan among them (vision 4.8, 7). If
   the D4 fallback applies, the release contains the plan, and this
   plan records the deferral of the rule (ADR 0014).

XM3-21 then turns item 6 into the nightly job. That is not part of the
gate.

### 6.1 Quote presence on R-FULL and R-M3

The criteria of x-m2 section 3.6 for XM2-16 apply per market maker and
per listed instrument, counted over collateral views (sub-step 2.8)
where the instrument is `Active`: a side is missing for at most
`G_quote` consecutive views, and the share of views with both sides is
at least `r_quote`. A newly listed instrument is counted from a declared
`W_list` after its listing. `W_list` is new in this plan: x-m2 section
3.6 has only `G_quote` and `r_quote`, because X-M2 lists everything at
`t_0`. ECON 3.11 defines it (XM3-03): default 2 s, counted from
`max(t_warm, t_list + W_list)`, for rolls and refresh strikes alike. `G_quote`, `r_quote` and
`W_list` are in the manifest, and the manifest is rejected unless
`0 < r_quote <= 1`, `G_quote >= 1` and `W_list >= 0`.

## 7. Decisions

Open unless a date is given. D1 to D6 are settled by XM3-04 (D5 by the owner, on the options XM3-04
presents), D7 to D9 by
XM3-03, D10 by XM3-05, D11 by XM3-19. D1 to D6 are decided: ADR 0014,
2026-11-10.

| Id | Question | Options | Recommendation |
|---|---|---|---|
| D1 | How the liquidation plan executes (crosswalk X6) | (a) privileged-immediate: a core sub-step after 2.8 submits the plan at `t` with no latency; (b) a liquidator agent with latency | decided 2026-11-10 (ADR 0014): (a), in core sub-step 2.9; CORE 2.2 rule 2 is amended |
| D2 | Whether liquidation races the account's own orders | (a) the resting orders are cancelled first, in the same input (ADR 0009, proposed); (b) they stay | decided 2026-11-10 (ADR 0014): (a), with cancel reason `Liquidation` |
| D3 | Ledger and admission authority (X2, X3; ADR 0008, 0009), and where margin-rs code sits | X2: (a) the core ledger stays, (b) embed a margin-rs ledger. X3: (a) the ECON 11 module, (b) the core calls pure margin-rs functions synchronously | decided 2026-11-10 (ADR 0014): X2 (a). X3 (b) only for the rule of D4 and for the plan; margin-rs is a direct dependency of `xynthex-core` in the core set. The insurance fund and auto-deleveraging stay in the core ledger |
| D4 | The X-M3 margin rule | (a) keep the ECON 11.2 per-position rule and add liquidation only; (b) portfolio margin from margin-rs as the admission rule, with a new rule id; (c) portfolio margin computed by margin-rs and reported, admission stays ECON 11.2 | decided by Joaquin 2026-11-10: (b). (c) is the fallback if the release does not meet ADR 0013 in time, recorded as a deferral. ADR 0014 |
| D5 | How `INSURANCE` is funded and how a shortfall is allocated | funding: an endowment at `t_0`, a share of fees, or a liquidation fee. Allocation: auto-deleveraging (named in ECON 11.3), a pro rata socialised loss, or the CCP keeps it | decided by Joaquin 2026-11-10: auto-deleveraging, as in real venues, over the pro rata socialised loss the plan proposed. Funding by a declared endowment at `t_0` (ECON 10.5). ADR 0014 fixes the ranking, the price and the journal entries |
| D6 | XYZ collateral haircuts (ECON 11.3) | (a) XYZ stays at zero collateral (ECON 11.1, "in v1"); (b) a declared haircut | (a) for admission and margin. Decided by Joaquin 2026-11-10 (ADR 0014): the XYZ of an account in liquidation is sold in the spot book by the liquidation, and the auto-deleveraging price shift is capped at `adl.max_shift`, default 0.10 |
| D7 | The calendar of the gate run: the quarterly rule is months away, beyond an AFAP CI run | (a) the real calendar of ECON 3.6 and a long run outside CI; (b) the rule periods become declared run parameters, and R-M3 compresses them; (c) both | decided by COORDINATOR 2026-11-10: (c). R-M3 on a compressed, declared calendar in CI, and R-FULL (B4) on the real calendar. The compression is one declared day length (`calendar.day`), not one period per rule, so the rule sequence equals the real one. ECON 3.7, 3.8; CORE 10.2, 14 |
| D8 | Number of futures: ECON 3.6 defaults to 4 with an optional fifth, CORE 14 B4 and vision 2 ("7 linear books") use 5, and `expiry_grid` may return fewer than 4 when two rules share a date | (a) 4; (b) 5, with the second weekly; and a rule for shared dates | decided by COORDINATOR 2026-11-10: (b). 5 futures (two weekly, one monthly, two quarterly dates) on every start instant; a shared date belongs to the first rule that reaches it and the later rule extends. 4 stays a declared option. ECON 3.6, 3.8 |
| D9 | The strike generator and refresh: ECON 3.5 names OCOB's `StrikeGenerator::refresh_strikes`, which the core bans (CORE 10.2) | (a) a Xynthex integer generator, grid fixed per listing, a new grid at each roll; (b) as (a) plus refresh that only adds strikes, at declared instants in 2.7; (c) lift the ban for the OCOB generator | decided by COORDINATOR 2026-11-10: (b). A Xynthex integer generator, the grid fixed per listing, a new grid at each roll, and refresh that only adds strikes at declared instants in 2.7. The OCOB ban stays. ECON 3.5, 3.9; CORE 2.2 rule 9, 8.1 |
| D10 | The `book` volatility source: ADR 0010 puts surfaces in OptionStratLib (N-OS2), ECON 8.3 keeps OptionStratLib pricing out of the core | (a) wait for an N-OS2 release that meets CORE 2.4; (b) a Xynthex solver and interpolation in `xynthex-kernels`, OptionStratLib as test oracle; (c) defer the `book` source | decided by XM3-05: (b) for the solver, the surface and the checks (ECON 6.6, 6.7; CORE 8.5). The checks are deterministic on `Decimal` over the listed grid, so no deferral is needed. ADR 0010 amended. XM3-09 does not gate the exit |
| D11 | When N is fixed and whether the 0.5 factor stays (CORE 14 justifies it as headroom for ledger, margin and agent growth in M3) | (a) B4 once the full set and the B4 agents exist, before the risk slices, N = 0.5 x median; the gate reruns on the merged code; (b) B4 only at the end, factor 0.5; (c) at the end, no factor | (a): the gate then tests that the risk work fits the headroom |
| D12 | Hedgers and informed traders (vision 3) | (a) X-M3; (b) X-M5, with the scenario library | (b): B4 does not list them |

## 8. Exit and what is carried to X-M4

X-M3 exited on 2026-11-12 (owner decisions of that date):

1. Items 1 to 5 and 7 hold on the merged code, with R-M3 under the D4
   fallback `xynthex-m2/1`. XM3-13c (the scenario rule's admission
   remedy and a third liquidation variant under the rule) becomes
   XM4-00, the first slice of X-M4. This use of the D4 fallback differs
   from ADR 0014's definition: there the trigger is a missing margin-rs
   release and the view reports the scenario figures as information;
   here the trigger is the scenario rule's admission cost, and under
   `xynthex-m2/1` no scenario figure is computed or reported (the venue
   computes scenario values only under the scenario rule).
2. N = 0.2 is accepted: ADR 0007 is accepted and the vision section 8
   amendment is applied. The owner exited X-M3 ahead of the x86_64
   re-measurement on the merged code, with this reopen clause: if that
   run gives a median below what N = 0.2 requires under the CORE 14
   rule, the exit is reopened and brought back to the owner. The rule
   (N = 0.5 x the median, rounded down on the 1-2-5 series) keeps
   N = 0.2 for a median from 0.4 up (below 1.0), so the threshold is a
   median of 0.4. Result: the full B4 at b650b85 (2026-11-12) gives a
   median of 0.655 (p10 0.633, p90 0.676), above 0.4; the exit stands.
   Item 6's figure is now measured on the merged code on the slower
   reference machine; its idle-host condition was not met (no round was
   quiet; ADR 0007), and N = 0.2 holds with a wide margin (0.655 against
   0.4). Also,
   `tests/exit_gate.rs` still checks the ADR text, not a measurement.
3. The nightly B4 schedule exists (`docs/ci.md`).
