# X-M4 plan: the gateway and the frontend

Status: every exit gate item (section 6) holds on the merged code at d493ac18
(2026-11-14, after !150); the gate record and what is carried forward are in
section 8. XM4-00b stays unscheduled and unowned; ADR 0015 is still `proposed`.
It is built from vision sections 4, 7 and 9,
`docs/design/core-sequencer.md` (CORE), `docs/design/economics.md`
(ECON), the inventories `IronFix.md`, `IronSBE.md`, `fauxchange.md`,
`Option-Chain-OrderBook-Backend.md` and `Option-Chain-OrderBook-FrontEnd.md`
under `docs/design/inventory/` (and the review of a private frontend of
OptionChain-Simulator, not published),
`docs/design/backlog-crosswalk.md`, `docs/plan/x-m2.md` and ADRs 0001,
0005, 0008, 0012 and 0013.
Milestones use the prefixes of ADR 0013.

**Dependency on X-M3.** X-M4 code starts after the X-M3 exit gate. The
design slices XM4-01 to XM4-04 are documents and may start during
X-M3, once the X-M3 design slices are merged. It assumes
the full instrument set (about 650 books, vision 2 and 8), lifecycle and
rolls, liquidation and margin are merged. Every slice below is a delta
on that code. Where this plan names today's code (for example
`ClockMode` or `Owner::Session`), it means the X-M2 code as merged; if
X-M3 renames an item, the slice follows the new name.

## 1. Scope

From vision section 7, row M4: the gateway (FIX, SBE, WS) and a new
frontend. Exit criteria: paced real time mode; an external FIX client
trades; the frontend shows all books. X-M2 plan section 1.2 deferred
the paced mode in the driver and the edges to this milestone.

The central constraint is determinism (vision 4.1, 4.2). The core stays
a deterministic state machine while external clients trade. An external
command reaches the core in one way only (CORE 7.3):

1. the edge pushes it into the driver's bounded ingress queue;
2. the driver drains the queue before it pops the next event (CORE 2.3)
   and admits each session item at
   `t_adm = max(t_now, t_last + 1 ns, previous session t_adm)`, plus the
   account's declared inbound latency for class 3 items, and each
   operator item at `t_last + 1 ns` (`docs/design/gateway.md` 4.2);
3. the admitted item gets a `Seq` and is appended to the input tape
   before the core applies it (CORE 2.3, 10.1).

Queue arrival order is the only point where external non-determinism
enters. Once dispatched, the item is ordered and recorded, so the input
tape replays to the recorded output hash under any clock mode (CORE 4,
CORE 11 item 1). A run with an external session has tier `External`:
it is reproducible only through its tape (CORE 5.6, vision 4.2).

### 1.1 Built in X-M4

| Area | Source | Content |
|---|---|---|
| Paced clock mode | CORE 4.3, vision 4.3 | speed factor `k`, the wall anchor, speed change as a class 0 input, lag reported outside the tape |
| Ingress | CORE 2.3, 7.3, CORE 17 item 10 | one bounded multi-producer queue, drained before the pop; the `t_adm` rule |
| Sessions in the core | CORE 2.2, 7.1, 7.2, 7.3 | `SessionOpen` (class 0), commands owned by a session (class 3), `SessionClose` (class 3) with cancel on disconnect |
| External accounts | ECON 10.5, 11.2, ADR 0008, CORE 7.1 | declared accounts with endowments at `t_0`; the core's admission is the only admission |
| Recording | CORE 7.3, 10.1, 10.2, vision 7 M1 requirement 1 | external records without transport timestamps; the `diag/` side file; manifest flags for external participants and tier |
| Fan-out | CORE 1, 5.5 | an edge hub that reads committed outputs and never writes into the core |
| FIX edge | vision 4.4, IronFix.md | order entry for external clients on the IronFix acceptor |
| SBE edge | vision 4.4, IronSBE.md, IronFix.md | binary market data from a Xynthex schema, and order entry through the IronFix `FixpAcceptor` (D3 (b)) |
| WS and REST edge | vision 4.4, ADR 0005 | streaming market data, queries and commands for the frontend |
| Frontend | vision 5, ADR 0005 | a new React and TypeScript application that shows every book |
| Exit evidence | CORE 9 items 4 to 6, CORE 11 | replay of an external tape, mode independence on the driver's paced mode, observer neutrality for subscribers |

### 1.2 Not in X-M4

- **Lockstep and RL:** the lockstep mode and tessera-rl (X-M5). CORE
  7.3 lists lockstep controllers among the ingress producers; whether
  X-M5 uses this milestone's queue is decided in the X-M5 plan.
- **Real connectivity:** no connection to a real exchange and no real
  money (vision 9). Xynthex is one venue (ADR 0012).
- **New order kinds:** the edges expose the command set the core has at
  the end of X-M3 (CORE 5.2: "external sessions use the same command
  set"). X-M4 adds no order kind.
- **Deposits and withdrawals during a run** (ECON 10.5).
- **Re-simulation of external runs:** refused by tier (CORE 11 item 2).
- **Scenario library, metrics and the experiment registry** (X-M5).
- **CME compatibility:** the SBE schema is a Xynthex schema. MDP 3.0 and
  iLink 3 schemas are not expected to generate correct code on IronSBE
  0.8.0 (IronSBE.md, gaps; the inventory did not run the codegen).

## 2. Repository layout changes

The crate split is decision D1, decided by the owner on 2026-11-12: FIX on IronFix, SBE on IronSBE, and a crate of its own for WS and REST. The table shows that layout.

| Crate or directory | Content | Rules |
|---|---|---|
| `xynthex-core`, `xynthex-types` (changed) | session inputs and their `xenc` records; `xenc` tags are append-only (CORE 10.1) | core rules, unchanged (CORE 2.4) |
| `xynthex-tape` (changed) | the `diag/` writer, never hashed (CORE 10.1) | core rules; the wall values it stores are passed in by the driver |
| `xynthex-driver` (changed) | paced mode, the ingress queue, `drain_ingress` in the dispatch loop | driver rules. The pacing component is the driver's only wall clock reader (CORE 4.3). No dependency on an edge crate or on an async runtime |
| `xynthex-gateway` (new) | session registry, ingress handles, the fan-out hub and its book replica | edge rules, below |
| `xynthex-fix` (new) | the FIX dialect on `ironfix-engine` | edge rules |
| `xynthex-sbe` (new) | the SBE schema, generated codecs, the market data publisher, and SBE order entry on the IronFix `FixpAcceptor` (D3 (b)) | edge rules |
| `xynthex-ws` (new) | the WS and REST server: market data, queries, order entry and account views for the frontend | edge rules |
| `frontend/` (new, D10) | the React and TypeScript application | not a crate; its own CI job |
| `xynthex-scenarios` (changed) | the R-M4 scenario, the external FIX and SBE test clients, the gate harness; the `xynthex` binary, which gains the `serve` entry: the composition root that wires the driver, `xynthex-gateway` and the edge crates (no edge crate depends on another, so `serve` cannot live in one of them) | test only, except the binary, which follows the edge rules |

**Edge rules.** Edge crates run on their own threads and talk to the
driver only through bounded queues (CORE 1, 7.3). They may read the wall
clock, spawn threads and use `HashMap`: like the driver, they carry no
`clippy.toml` ban file (`docs/ci.md`). In exchange they obey five rules:

1. **Dependency direction.** No core crate (`xynthex-types`,
   `xynthex-core`, `xynthex-kernels`, `xynthex-tape`), `xynthex-driver`
   or `xynthex-agents` depends on an edge crate, on `ironfix-*`, on
   `ironsbe-*` or on an async runtime. A test on the resolved graph
   checks it, like `dependency_floor`. The core fingerprint (CORE 10.2)
   therefore never covers edge code. The rule's intent is that no
   runtime runs below the edges. One recorded exception (XM4-09,
   coordinator decision): `orderbook-rs` 0.15 depends on `tokio`
   unconditionally, so `tokio` is linked into the core without being
   started. The test tolerates exactly that one edge, `orderbook-rs ->
   tokio`. It fails on any other path to a runtime, a gateway or edge
   crate, or `ironfix-*` and `ironsbe-*`. It also fails on any of these
   crates listing a runtime directly, and on any of their sources naming
   `tokio`, `async fn`, `.await` or `block_on`. An `orderbook-rs`
   feature for `tokio` is proposed to its owner.
2. **Ingress only.** An edge has no reference to the core. The only
   write path is the ingress handle (CORE 1: "fan-out never writes into
   the core").
3. **No time in an ingress item.** The item type has no time field. The
   driver assigns `t_adm`. Transport timestamps (FIX `SendingTime`, SBE
   header times, socket times) go only to `diag/` (CORE 7.3, CORE 12).
4. **Outputs are read after commit.** Edges build what they publish
   from committed outputs through the hub's replica (CORE 5.5). They
   never read core state from another thread.
5. **Published values are not recomputed.** An edge sends integer ticks
   and lots, and published `Decimal` values as published (ECON 2.1, 2.2
   rule 3, ECON 4). No binary float appears on a wire format.

## 3. Slices

Every slice is one MR with the consensus of the reviewers the owner
names, signed commits and `make pre-push` clean. Today the reviewer is
REVIEWER alone (owner decision during X-M2); REVIEWER-2 joins when it
is available again. Sizes follow the backlog convention:

- **S:** one component and its focused fixtures.
- **M:** one bounded vertical slice.

In the tables, IMP-01 is IMPLEMENTER-01 and IMP-02 is
IMPLEMENTER-02.

### 3.0 Carried from X-M3

X-M3 exited on the D4 fallback rule (`docs/plan/x-m3.md` section 8). Its
slice XM3-13c is the first slice of X-M4.

| Id | Size | Owner | Slice | Depends on | Acceptance |
|---|---|---|---|---|---|
| XM4-00 | M | IMP-02 | The scenario rule's admission remedy | XM3-13b, XM3-20c | Under `xynthex-scenario-pm/1` R-M3 runs about 100 times slower than under `xynthex-m2/1` (27 simulated seconds: 2.1 s against 202 s, release, M4): each admission evaluates the account's positions and every resting order over 30 scenarios through margin-rs, three times with the amended bound. Remedy: incremental figures or per-account caching of the scenario sets, with results bit for bit equal to the full recomputation (every golden and tape hash unchanged) and a property test against it after random order sequences, as in XM3-18b. Acceptance: R-M3 under the scenario rule within a stated multiple of its M2 time, and a third liquidation variant under the rule joining the release gate `make gate`. Its outcome decides R-M4's margin rule: `xynthex-scenario-pm/1` if the acceptance holds, the D4 fallback `xynthex-m2/1` otherwise. Carried from X-M3 as XM3-13c by owner decision (2026-11-12); first slice of X-M4 Built (XM4-00, !89): profiled first (release, R-M3 under the rule): 97 % of the time in the scenario figures, 85 % in margin-rs `evaluate`, mostly exact 768-bit products over the legs and every resting order for both sets, up to three times per admission. Remedy without a margin-rs release: `scenario_exact` computes the same exact `S`, `F`, `G` and figures in `i128` at one scale, only inside a domain where every margin-rs result is provably exact (a rule margin-rs accepts: cash scale at most 18, rates in [0, 1], no empty grid; its validations pass; the scale is at most 28; a bound on every sum below `2^96`; a dense table built for the rule's grids), margin-rs otherwise; the host option `HostOptions::MARGIN_RS` turns the fast path off for the release comparison `make gate-slow` (`docs/ci.md`); used by admission (the `D_adm` bound, the scenario maximum, the reducing test with resting orders) and the collateral views, the liquidation plan staying in margin-rs (ADR 0014 "Split" amended). Equal results: R-M3 under the rule has main's tape hashes at 1, 3 and 5 days, every golden and pinned hash unchanged, a property test over random sequences (accepts, partial fills, cancels, replaces, expiries, mark and scenario-value updates) against margin-rs, and debug builds compare every fast figure. R-M3's first 3 compressed days: 6.2 s under the rule against 1.7 s under M2, a multiple of 3.6 on an M4 (174 s before; the reviewer measured about 3.1 on a loaded M5), bounded by the option repricing for the scenario values at each mark (29 %) and building the legs (18 %). The third variant `rm3_liquidation_pm(6)` (covered, 7 compressed days, `ClosedCovered`, the same 5,879.833767 USDC draw) is in `make gate` with pinned hashes, equal on main's margin-rs-only path (626.6 s against 25.7 s); `make gate` on the M4 went from about 99 s to 129 s. B4 hashes unchanged. Outcome: the acceptance holds, so R-M4 runs under `xynthex-scenario-pm/1`; the Linux gate job takes about 555 s with the third variant, accepted |
| XM4-00b | M | unowned | The M2 admission remedy of ADR 0007 | | Unscheduled. ADR 0007 ("Bottleneck and remedy"): aggregates of the reservation and margin terms per account and instrument, so admission under `xynthex-m2/1` costs a constant in the resting orders, with exact results; then B4 is rerun on both machines and N measured again (vision section 8). Recorded here so it is not lost; no owner or date yet |

### 3.1 Design (merges first)

The design documents do not specify the items below. No implementation
slice that depends on one of them starts before it merges with
consensus. Each closes the decisions of section 7 that it names.

| Id | Size | Owner | Slice | Depends on | Acceptance |
|---|---|---|---|---|---|
| XM4-01 | S | IMP-01 | Design: ingress, sessions and paced operation. A CORE amendment (sections 2.2, 4.3, 7.3, 10.2) and `docs/design/gateway.md`. **Built (!88):** `docs/design/gateway.md` sections 1 to 11 and 14 (sections 12 and 13 are placeholders for XM4-02 and XM4-03), and the CORE amendment of sections 2.2, 2.3, 4.1, 4.3, 5.2, 5.5, 5.6, 7.1, 7.3, 10.1, 10.2, 10.3 and 17 items 21 to 36; D4 to D8 closed, and the session part of D9 | the X-M3 design slices merged | fixes: the admission instant of a class 0 `SessionOpen` that comes through ingress; the fields of the session records ("the client fields", CORE 7.3); the policy when the ingress queue is full; where a session's inbound latency is declared; outbound delivery to sessions; market data connections that are not core inputs; who sends speed changes and the stop; the content of `diag/`. Closes D4 to D8. The CORE 2.2 table keeps its order. The amendment leaves the lockstep wording of CORE 7.3 untouched: that is X-M5 D1 |
| XM4-02 | S | IMP-02 | Design: the FIX dialect, in `docs/design/gateway.md`. **Built (!92):** `docs/design/gateway.md` section 12: 12.1 shared order entry rules S1 to S7 (cited by section 13), 12.2 to 12.9 the FIX 4.4 dialect, 12.10 the XM4-11 fixtures; D2 and the `SendingTime` part of D9 closed | 01 | fixes: the FIX version and message set; logon and session rules; instrument identification for spot, futures, the perpetual and options (IronFix.md gap 4); the mapping of FIX `ClOrdID` to the core `ClOrdId` (`u64`, CORE 7.1); the mapping of each core output to `ExecutionReport`, `OrderCancelReject` and `BusinessMessageReject`; simulated time in `TransactTime (60)` (IronFix.md gap 1). Closes D2, D9 |
| XM4-03 | S | IMP-02 | Design: market data content, the SBE schema and the WS and REST protocol, in `docs/design/gateway.md` | 01 | fixes: the SBE order entry messages and their FIXP mapping (Negotiate, Establish with the account and cancel-on-disconnect, Terminate, keepalive, orders to commands, outputs to responses, retransmission and gap of the account's flow; gateway.md 5.6); snapshot plus sequenced delta per instrument, with deltas that carry the resulting level quantity (Option-Chain-OrderBook-FrontEnd.md, "Copy"); every agent's order moves the stream (Option-Chain-OrderBook-Backend.md, the requote gap); units as integer ticks and lots; reference prices, funding and lifecycle messages (ECON 4 to 7, 15); instrument definitions; the SBE schema inside the IronSBE 0.8.0 limits (IronSBE.md reuse item 1); the SBE transport; REST commands and queries (ADR 0005). Closes D3, D11. **Built (!90):** `docs/design/gateway.md` section 13: the shared order entry rules for FIX, SBE and WS (13.1), the released feed view (13.2), the wire unit contract (13.3), the market data messages, the SBE schema and transport (13.4, 13.5), SBE order entry over the IronFix `FixpAcceptor` (13.6), gap detection and resync (13.7), WS and REST (13.8), invariants I21 to I29 with the tests of XM4-13, 13b, 14, 15, 17 to 19 (13.9); D11 closed; departures and upstream gaps in 13.10 |
| XM4-04 | S | IMP-01 | ADR: frontend stack details and repository location | none | ADR 0005 leaves state, charting and build tooling to "M1/M4 design"; the ADR fixes them, the test tooling and where the code lives. Closes D10 Built: ADR 0015 (!54, `proposed`: the location decided by the owner on 2026-11-10, the rest awaiting consensus); the stack it names is the one XM4-17 built (!95) |

### 3.2 Runtime

| Id | Size | Owner | Slice | Depends on | Acceptance |
|---|---|---|---|---|---|
| XM4-05 | M | IMP-01 | Paced mode in `xynthex-driver`: a `Paced` implementation of `ClockMode` with speed factor `k`, the wall anchor `(w0, t0)`, a `Wait::IngressArrived` result, and the speed change as a class 0 control input that re-anchors. **Built (!91):** `scheduler::paced` with `Paced`, `Speed` (the range and 6 decimal places), the `WallSource` trait with `SystemWall` and `ScriptedWall`, the `PushSignal` that wakes a wait (the queue that raises it is XM4-06), the lag meter and its `diag/` lines through `PacedDiag` (anchor, lag, overflow; the hub status notice is XM4-09); `ClockMode` gains `start`, `on_speed_change` and `on_seal`, `ControlEvent` gains `speed_change`, and the loop re-anchors after a speed change is taped and applied; the core records `VenueInput::SpeedChange` and `VenueOutput::SpeedChanged` (`xenc` tags 16 and 14; golden vectors stay with XM4-07a); the harness `Paced` of `tests/goldens.rs` is replaced. A speed change through the real venue loop (admitted, dispatched by `Dispatcher::run` over R-M2 or R-FULL, and replayed) is carried by XM4-06 or XM4-16; here it runs through the loop on the driver bench and through the venue only by replay | 01 | CORE 4.3. Wall time comes from an injected source, so tests script it. When the core falls behind, events run as soon as possible, none is skipped and the order is unchanged. A paced run with no ingress gives the same input and output hashes as the AFAP run. The harness `Paced` of `tests/goldens.rs` is replaced by the driver's mode (CORE 9 item 5; X-M2 gate item 4) |
| XM4-06 | M | IMP-01 | Ingress: the bounded multi-producer queue and `drain_ingress` before the peek in `Dispatcher::run`. **Built (!93):** `scheduler::ingress`: typed handles from the clonable `IngressHandles` factory (`OperatorHandle`; `PendingHandle`, consumed by its one open; `SessionHandle`, commands then one close, its clones sharing the session's in-flight count and closed state), `Ingress` (the driver side, with validated limits `C`, `R` and `F`, and a closed state set at the seal and on drop: later pushes are refused, and what was still queued is listed), the admission of gateway.md 4.2 at the watermark floor, and `Dispatcher::run_with_ingress` draining before the peek, for a mode that gives `t_now` (`IngressClock`); an empty event queue waits for ingress; at the seal the undispatched items go to `diag/` (I20). The producer side of the speed change: `IngressHandle::speed_change` validates `k` and the control carries the `Speed`. R-M2 takes operator items through ingress (`rm2::run_with_ingress`); R-FULL shares the control type `rm2::Control`. Stand-ins until later slices: the session item type is generic (records in XM4-07a), the trace counter is in the queue and the dispatch releases the in-flight count (both move to the XM4-09 registry and hub). For XM4-07a: `t_adm` and `latency` in the admitted payloads are for the driver and `diag/`, not record fields | 05 | CORE 2.3, 7.3. Items are admitted in queue order at `t_adm`. An item admitted below `next.t` is dispatched before `next` (CORE 17 item 10). The key `(t, class, sub)` never decreases (CORE 10.3 step 3). Property test: for any interleaving of producers, the recorded tape replays AFAP to the recorded output hash. AFAP accepts no ingress (CORE 4.1) |
| XM4-07a | M | IMP-01 | Core session lifecycle: `SessionOpen` (class 0, `SessionId` assigned in seq order), `SessionClose` (class 3) with cancel on disconnect, and their `xenc` records. **Built:** `xynthex-core` `sessions` (the session table), `VenueInput::SessionOpen` and `SessionClose`, the session outputs and `CancelReason::SessionClose` with their `xenc` tags, the replay row and the I16 check (`run_files::check_ingress`), tests in `xynthex-scenarios/tests/sessions.rs`; readings in gateway.md 5.5.1 | 01, 06 | CORE 2.2, 7.1, 7.3. `SessionOpen` changes no resting order and posts nothing to the ledger. The L2 deltas of a `SessionClose` cover every touched level (CORE 17 item 6). Golden vectors for the records; no record has a transport timestamp or a wall time (CORE 7.3). The manifest records external participants and tier `External`; `resim` refuses the run (CORE 10.2, 11) (!94) |
| XM4-07b | M | IMP-02 | External commands through admission and the ledger: orders with `Owner::Session`, the session's declared account, cancel and replace by `ClOrdId`. **Built (!100, !104):** the checks of gateway.md 5.4 and the cross-session cancel in `Venue`, the new reject reasons and their `xenc` tags, `ExternalAccount` in the R-M2 (config schema 7) and R-FULL (config schema 4) manifests with validation, tests in `xynthex-scenarios/tests/sessions.rs`; readings in gateway.md 5.5.1. **Split** (2026-11-12): this MR is the manifest declaration, the command checks, the cross-session cancel and the R-FULL replay sequence check; **XM4-07b-2** (depends on 07b and XM4-08) wires the live session path on R-M2 and R-FULL (session items through ingress, open on class 0, commands and close at `t_adm + L`, an R-FULL ingress runner), with a live run that opens, trades, closes and replays from its directory; the live-session I6 and I15 are the follow-up MR on branch `xm4-07b3-live-diag` (`tests/live_diag.rs`), on XM4-08's diag writer; its I15 is a harness until XM4-10 and XM4-16 rerun it on the real edge (review of !107, F2). Run-file versions (team lead, 2026-11-12): R-M2 config schema 7 and R-FULL version 4 are 07b's; XM4-09c takes R-FULL version 5 for the declared external feeds. **Open item for the X-M4 exit** (section 3.7 is not on this base): a distinct `ReduceOnly` reject reason on the wire. Today a refusal of an order because the account is `ReduceOnly` is `Admission(InsufficientCollateral)`, for agents and sessions alike; a distinct reason would add a core output variant (a new `xenc` tag), a new S1 name and number (gateway.md 12.1), its FIX, SBE and WS renderings, and it would move the output hash of every golden whose tape holds such a refusal | 07a | CORE 5.2, 7.1; ADR 0008; ECON 10.5, 11.2. An external order passes the same rate limits and collateral check as an agent's, and its rejection is taped. A duplicate `ClOrdId` within a session is rejected. A session may cancel by `OrderId` any resting order of its own account (CORE 5.2 as amended); the cancel report goes to the requesting session and outputs on a closed session's orders reach the account's live sessions (`docs/design/gateway.md` 5.4, 6.3); the `CancelOrder` doc comment is updated. A session trades only on an account declared with its endowment in the manifest. The ledger reconciles to zero after every input (ECON 10) |
| XM4-08 | S | IMP-01 | The `diag/` side file: wall times of admission, transport timestamps, session details and lag reports | 05, 06, 07a | CORE 10.1, 7.3, 4.3. Nothing in `diag/` enters a hash. Replay with `diag/` deleted gives the same result. The JSON manifest rule applies: `diag/` is never read back by replay. **Built (!99):** `xynthex_tape::diag::DiagFile` (generic: JSON lines, the execution line first, buffered and flushed on request, disabled on failure with a lost count); in `xynthex_driver::diag::gateway`, outside the core fingerprint, the gateway's vocabulary: `GatewayWriter` and the typed `GatewayLine` (enums for every reason and result, bounded `ClientText`, a cap of client-caused lines per wall second across connections with a `suppressed` count, edge rejects counted per connection and reason with a sample trace and dropped at close), `DiagConfig` and `write_config`; they move to `xynthex-gateway` once !96 is on main; `xynthex_driver::diag::DriverDiag`, one writer for the pacing and ingress lines (content unchanged) plus `hub_wait` and `abort`; the dispatch line's wall reading and the undispatched line's `item`. The secrets test is a harness until XM4-10 and XM4-16 rerun it with real logons (a wrong password, a token in the wrong field, a refused Logon whose error text is logged). The gateway writer thread is XM4-09's; the gateway lines are written by those slices through this API. I6 and I15 run live with operator items through ingress and with session records spliced into the tape; the live session versions (session items through ingress, external accounts declared in the manifest) go with XM4-07b |
| XM4-09 | M | IMP-01 | `xynthex-gateway`: the session registry, ingress handles, and the fan-out hub with its book replica and bounded queues to publishers; and the driver side of D7: `FeedRelease` scheduling for declared external feeds, the hub queue and its notices (`Dispatched`, `Committed`, `Release`, status, `Sealed`), the external feeds in the manifest | 06, 07a | CORE 1, 5.5. The hub reads committed outputs only. Its replica equals the core books at every seq (differential test). The slow consumer policy of XM4-01 holds: a stalled subscriber cannot change the tape. Edge rules 1 to 4 of section 2, with the dependency test; and the instrument sets of declared feeds that grow with listings ("every listed instrument", "every option of expiry `T`"), with the CORE 5.3 and 10.2 text that declares them (gateway.md 13.2): needed by gate item 7 on a calendar with rolls. Note from XM4-07b: a cancel report carries no session; the hub takes the order's owner from its order table and the requester from the taped input or the `Dispatched` pairing In four MRs (09a to 09d, accepted): 09a the crate, the session registry and the hub queue; 09b the book replica (I14) and the outbound queues with the slow consumer policy (I13); 09c the external feeds, `FeedRelease` and the feed views (I17, I19; gateway.md 13), the product scoped feed sets that grow with listings (13.2) with their CORE 5.3 and 10.2 text, and the held collateral views released by the rule of 13.8.4 (I29); 09d the report routing and store (gateway.md 12.1 S6, S7). Review of !96 (F1 to F12) applied: a session's close is structural (the last clone of a `GatewaySession` that never pushed its close pushes `SessionClose { Disconnect }`, so a dead pending open, an answer never read and a lost session are one path, exactly one close); a gone hub ends the run (`AbortCause::HubGone`) and a driver gone without a seal ends pending logons; the operator's handle is the composition root's only; the replica refuses a non-contiguous seq and classifies every output by name; a logon needs an `Authenticated`, which only `Credentials::authenticate` builds; a command carries its `RequestRef`, stored under the push's lock; one hub inbox with two bounded queues; the at-commit replica is not reachable by an edge (the hub answers only whether it differs); the wake callback contract; the dependency test's wider runtime list, `async` blocks, strings, the exception's need and the gateway's own dependencies. Built (09a): `xynthex-gateway` with no async runtime (accepted; gateway.md 2: threads and locks over bounded queues, `try_push` with a wake callback the edge supplies; each edge brings its own runtime). The driver's hub queue (`scheduler::hub`): bounded, the driver waits when it is full and counts the waits, `Dispatched`, `Committed` and `Sealed` (`Dispatcher::run_with_hub`, `run_with_ingress_and_hub`); status notices come with the lag report. The registry: the account's inbound latency, `max_sessions` and `cancel_on_disconnect` from the declared external accounts, never from the caller; the run's trace counter (`TraceCounter`, given to the queue by `Ingress::with_traces`); open, closing and pending sessions per account (I18); the in-flight count released from the hub's `Dispatched` notice; each open's trace paired with its `SessionOpened` or `SessionOpenRejected`; a dead pending open closed once with `Disconnect` (I12), never waiting on the queue. Tests against the R-M2 venue with no agents: I18 with `max_sessions = 1`, `L = 5 ms`, a close and an immediate reconnect (refused at the edge until `SessionClosed`, then accepted, the core's backstop never hit), I12, the in-flight release, traces unique across threads, a one-notice hub queue read slowly leaves the R-M2 tape unchanged, and the hub wait does not deadlock with the registry or the edges (gateway.md 6.1). Built (09b, on the same branch): the hub's book replica from the `Level` deltas and listings, equal to the core books at every seq (I14): a differential test on R-M2 in `make ci` and on R-M3's first two compressed days, with rolls, strike refreshes and released books, in `make gate`; the core gains a read-only `Book::levels` for it. Per-connection bounded outbound queues (`outbound::Outbound`, default 8192): the hub never waits; a subscriber that overflows is dropped and emptied, a session is marked slow and exactly one `SessionClose { SlowConsumer }` is pushed (tested with racing tasks against the core). I13 end to end needs published market data, so it comes with the feed views of 09c. Built (09c, on the same branch): one session item type with the live hosts (coordinator decision, agreed with XM4-07b2): the registry and `GatewaySession` push `xynthex_driver::session::IngressSession` (open with only its cancel on disconnect flag, a close with only its reason), the identity stamped from the producer by `core_input`, and the gateway's `SessionRecord` is gone; the registry is built from the manifest's `xynthex_core::sessions::ExternalAccount` and its `inbound_latency_ns`, so no second declaration can disagree; external feeds declared in the R-FULL configuration and its run files (version 5 only when a run declares feeds, so every other manifest is unchanged; a schedule rejection is recorded with its error's own encoding (`ScheduleError::encode`, a tag and its fields, golden in `every_driver_end_has_its_recorded_form`) in `AbortCause::Schedule { error }`, so the run writer never refuses an end; the hub serves one request per 64 notices even with the notice queue full (the request floor, `NOTICES_PER_FLOOR_REQUEST`, gateway.md 6.1); **version order, coordinator decision**: XM4-07b keeps R-FULL version 4 and R-M2 config schema 7 for the external accounts, and this slice takes R-FULL version 5 for the declared external feeds (rebased on XM4-07b), with each external account's feed checked against the declared feeds before any constructor and a typed refusal (`external.feed`), when the run declares feeds (a run that declares none, version 4, is not checked, so !100's run files still read); it adds no feed to the R-M2 config, so it takes no R-M2 schema; versions 1 to 4 and R-M2 2 to 7 still read and replay), `EveryDelta` only and ids unique (`external::validate`); a feed's set is fixed, every listed instrument, or every option of one expiry, growing at each `Listed` output through one `FeedFilter` shared by the driver's schedule and the hub's view; `FeedRelease { feed, seq }` at `max(t + latency, previous release)` on the feed's own `LAT_MD` stream (owner with the top bit set, apart from every agent feed), and the `Release` notice (`Hooks::release_of`, `HubSink::released`); the hub's released views (13.2): definitions and statuses, book deltas with resulting quantities, trades, marks, funding and reference values, `instSeq`, `defSeq`, `refSeq`, one release end, snapshots from the released view; the held collateral views of 13.8.4 (I29). Tests: I17 against the schedule rebuilt from the committed outputs, with a fixed, a drawn and a fixed-set feed, the tape unchanged by the feeds; subscribers from the start and from a mid-run snapshot equal, at every release end, the view rebuilt independently from the committed outputs up to the released `seq` (I19); a never drained subscriber is dropped and the tape is unchanged (I13); I29 at the hub API (latency, quiet feed, FIFO bound, seal); the manifest round trip and the `EveryDelta` refusal. Edge rule 1 is a test on `Cargo.lock` (`xynthex-gateway/tests/dependencies.rs`), with one recorded exception: `orderbook-rs` 0.15 depends on `tokio` unconditionally, so `tokio` is in the core's graph on main already, though no runtime runs there Built (09d, on the same branch): a live liquidation of an external account with a session open (review of !104, release gate in the `rm3` binary): the covered variant's leveraged account declared external, its agent's recorded orders pushed by a registry session during a paced R-FULL run with the hub inline (`rfull::run_with_ingress_and_hub`, the shape of a `serve` run); the session hears the 2.9 cancel (reason `Liquidation`) before the first `Started`, then each round's `Started`, plan orders and `Ended` of one input, and every record heard is the store's at its `acct_seq`; the liquidation closes `ClosedCovered` after 19 passes at the same instant as the agent-driven variant, whose outputs it equals but for the seq offset of the session's open and the leveraged orders' instants; the one `S1` type of 12.1 (`xynthex_gateway::s1`, coordinator decision: every edge uses it and keeps no copy; main plus XM4-07b's `SessionNotOpen` and `SessionAccountMismatch`; exhaustive maps from `RejectReason`, `ReplaceReject`, `CancelReject` and `OpenReject`, the suffix of `AdmissionOther` and `BookRefused` after a colon; names, numbers and order pinned against the design table); for the WS account views (13.8.4), `Registry::store(account)` and `HubRequest::AccountRecords`, every record of the account's store pushed in commit order with no session, and an expiry stored once per settled external account with its rows only; report routing and the account store of 12.1 S6 and S7 (`reports`): the hub's order table for external accounts only, from committed outputs, with the account of a liquidation order from its 2.9 input's `Started` and `Plan`; each member output routed to the requesting session for a response (with the dialect's `request_ref`, which `GatewaySession::command` hands over with the trace), to the owner session if live, or to every live session of the account (closed owner, liquidation, `AdlClose`, liquidation records), and appended to the account's store in every case: self-contained records `{acct_seq, seq, index, t, output, owner_session, requesting_session, request_ref, as_of}` (`as_of` the order's state just after the output; the side of the position before an `AdlClose` from the hub's position fold), bounded by `report_retention`, a terminal order leaving the table when its last record leaves the store; recovery answers of at most 1,000 with the gap marker, `through` and `latest`, read by each connection task through its own `ReplayCursor`, only while the live queue is below half its capacity. Tests against the core: a trade between two external sessions (responses with their reference, fills and `Done` with their `as_of`, `acct_seq` from 1 without a hole, live delivery), a closed owner's fill delivered to the account's next session, and a 300-record replay through an 8-message live queue with live traffic, everything delivered and the session never slow; the store's bound and gap answer. Edge rule 1 is a test on `Cargo.lock` (`xynthex-gateway/tests/dependencies.rs`), with one recorded exception: `orderbook-rs` 0.15 depends on `tokio` unconditionally, so `tokio` is in the core's graph on main already, though no runtime runs there Review of !105 (09c), fixed in 09c: M1 fail closed (an account whose feed has no view never gets a collateral view; `with_feeds` refuses an undeclared feed; `RFullConfig::validate_serve` refuses external accounts with no declared feed; R-M2 external accounts get no collateral view until 09e declares R-M2 feeds); M2 bounds (16 feeds, 60 s latency, fixed sets 1 to 4,096 instruments), `ScheduleError::FeedOverflow` (tag 6), one `FeedRelease { feed, at }` per feed and instant; M4 closed subscribers pruned, `MAX_SUBSCRIBERS` 1,024 per feed, `SubscribeRefused`, an undeclared account's view connection closed; L2 goldens; L3 version 5 refuses no feeds and unsorted or repeated fixed sets; L4 the I19 client checks trades, funding, statuses, reference values and `refSeq`; L6 the seal closes account view connections and a later feed subscriber gets `Sealed`. Moved to 09d: M3 (`run_with_ingress_and_hub` on both hosts, the registry driving a live host), the session proof on `AccountViews`, an unsubscribe request. Moved to 09e: L1 (an `Arc` snapshot per release, settled fixings dropped), L5 (the `BookDelta` doc), the R-M2 feed declaration. Review of !105, moved to 09d and done: M3 `rm2::run_with_ingress_and_hub` beside R-FULL's, with a registry session opening, trading and closing on the live R-M2 host and the run files replaying (P3); account view requests carry an `AccountProof` (only `Authenticated::view_proof` builds one, and `Registry::store` takes it too), so a connection reads only the account it authenticated; `HubRequest::Unsubscribe(Subscription)` closes and removes a feed, held view or record subscription at once. Built (09e, on the same branch): the reviewer's notes on !105: one release per feed and instant decided by `scheduled.contains_key(&at)` (same behaviour, read directly), the I17 test's schedule computed without `ExternalFeed` (probe P7), at most `MAX_ACCOUNT_VIEWS` (16) view and record connections per account. The gateway's `diag/` vocabulary moved from `xynthex_driver::diag::gateway` to `xynthex_gateway::diag`, with the review of !99: (A) an authenticated session's `edge_reject` lines are not under the shared unauthenticated cap; (B) `GatewayWriter::tick` for the idle writer thread, section 10's flushing text corrected, and the rule that `serve` calls `abort` last or from a thread it does not wait on; (C) the one `S1` type of `xynthex_gateway::s1` instead of a second list. The writer thread `spawn_writer` with a bounded channel (`DiagSender`, a try send that counts lost events) and an idle tick; the registry writes no line. From the review of !105: L1 one `Arc<ViewState>` snapshot per release, shared by subscribers and view requests (the replies carry it), and a settled expiry's fixings dropped; L5 the `BookDelta` order stated (every changed bid, then every changed ask, each ascending). R-M2 declares external feeds (`Rm2Config::external_feeds`, scheduled and released as R-FULL's, the accounts' feeds checked against them, `Rm2Config::validate_serve`): R-M2 config schema 8 (`CONFIG_SCHEMA_FEEDS`), written only for a run that declares one, so `CONFIG_SCHEMA` and the core fingerprint stay at 7 and versions 2 to 7 still read. Review of !106 (09d), fixed in 09d: H1 a cancel or replace reject is routed and stored on the sender's account, with no order fields when the order is another account's; M1 liquidation plan orders used up in plan order on each `Accepted` or `Rejected`, a rejected plan order stored and routed; M2 a session whose close is taken leaves the live set (S6 item 3) and still hears its own `SessionClosed` only; L1 record watchers pruned, capped at 16 per account, refused with no store or after the seal, closed at the seal; L2 a session's open and close not counted as undelivered; L3 the `BookRefused` suffix from a pinned table of the book's codes; L4 no silent order fields for an accept with no `New`, counted; L6 tests (the probes Q1, Q2, Q3, Q11, order table eviction, a 50,000 record store through a session, the threaded hub's subscriber mid run); L7 gateway.md S6 and S7. Moved to 09e: L5 (`AccountStore::replay` by offset). The account snapshot (coordinator decision on a question of XM4-15, types agreed with it): `HubRequest::AccountSnapshot { proof, queue, views, reply }` answers the account's open orders, positions, last liquidation status and last released collateral view, as of its store's latest record (`acct_seq`, input `seq` and `t`), with the record and view subscriptions registered in the same step; tests: an open order whose accept the store evicted is in the snapshot, a snapshot plus its records equals the final state, and the hub's answers and refusals. From the review of !106: L5 `AccountStore::replay` by offset. From the !106 re-check: the closing set cleared at the run's end (a close taken and never taped), a plan order on another instrument counted (`plan_mismatches`) instead of a debug assertion, the slow consumer close as a test (R2), and the Logout property of S6 (an order read before a Logout is admitted and its outputs recorded before the close; nothing read after it is admitted), per edge: WS and SBE wait for `in_flight` zero or a bounded deadline, FIX gets it from the IronFix drain (12.3), with its test. Review of !110, in a follow-up: a snapshot asking for views on an account with no feed is answered with no collateral and its views queue closed (not refused `Full`); the writer thread writes the channel's lost count as a final `lost` line; snapshot tests across an ADL close and an expiry settlement; the S6 Logout rule as a property, the mechanism per edge. From XM4-13b (found by its author): a session's command is in flight until the hub has routed its response (its input's `Committed`) or the run seals, not only until it is dispatched, so the S6 close drain sees every ack before the close; `GatewaySession::pending_commands` lists the commands undispatched at the seal, for `RunEnded` (13.6). |
| XM4-16 | S | IMP-01 | The `serve` entry in the `xynthex` binary (the composition root, section 2): a scenario in paced mode with the gateway listeners, and run control (speed, stop) | 05 to 09 | CORE 2.3: a class 0 stop seals the tape. A sealed external run replays with `xynthex replay`. Listeners bind to loopback unless configured; the process opens no outbound connection (vision 9, ADR 0012). The driver tells the operator's stop (run control) from the scheduled stop condition, and the run writer records the operator's as `Stopped`, not `Completed` (XM4-09c, `end_reason`). `serve` checks an R-FULL configuration with `RFullConfig::validate_serve` (XM4-09c, review of !105, M1): external accounts need a declared external feed, so under fail closed no account is left with no collateral view; it is that method's caller Built (!114, !122, !127, !128, !138): the operator's stop told from the scheduled one (`RunEnd::Stopped { by_operator }`, recorded `Stopped`); the driver status notice to the hub (`HubNotice::Status`, `HubStatus::driver`); `xynthex_scenarios::serve`, the composition root (registry and ingress, the hub thread with the declared feeds, the gateway `diag/` writer thread with its final `lost` line, the driver thread on the system wall clock, run control through the operator handle with the stop grace, the run files at the seal and `diag/` moved in), its checks (`validate_serve`, loopback listeners unless allowed, secrets for declared accounts only), the JSON configuration file, and `xynthex serve <config>` with a console (`speed <k>`, `stop`) and `SIGINT` / `SIGTERM` (signal-hook in the binary: the first stops, a second aborts). The edges are started through `EdgeContext` and watched (`EdgeHandle`): an edge thread that ends before the seal stops the run as the operator would, and `serve` names it (`EarlyEnd`; the dead listener note of !101). The WS and REST edge is started by `serve` on its listener (tokens per account and the operator's, the declared feeds, the hub's request queue) and watched through `WsServer::is_finished` and `ended` (XM4-15). The SBE edges are started by `serve` on their listeners: order entry over FIXP on `sbe` (`start_sbe`, XM4-13b; `k_cash` from the hub's view, the establish bounded by `open_wait`) and market data on `sbe_md` (`start_sbe_md`, `Protocol::SbeMd`; the WS tokens), each watched through `is_finished`. Section 11 tests: a lagging run (`k` = 1,000,000, its lag lines with late events) stops within the stop grace and replays; a WS connection over `max_connections` is closed at accept; no source of the workspace crates `serve` runs (derived from the workspace manifests, so the list cannot go stale) opens a client socket (no outbound connection). The lag ceiling (`lag_max`) belongs to the scripted R-M4 gate run of XM4-20 (plan section 6 item 1), not to this slice. The REST operator endpoint (agreed with XM4-15: `POST /api/v1/run/speed` and `/api/v1/run/stop` with the operator token, a `RunControl` handle passed to `WsServer::start_with_control`) is wired (!117 for the endpoint): `serve` implements `RunControl` into its control loop (the console's retry and stop grace) and starts the WS server with order entry and account views (`OrderPort`: the registry and the per-account secrets, an account token being its secret) and run control (`WsServer::start_with_control`); tests on a held scripted wall (no wall timing): an account token is refused run control, the operator's speed change is taped as `SpeedChange` and re-anchors, its stop seals as `Stopped` and the run replays; an account token opens an order session (`sessionInfo`, a taped `SessionOpen`). From !108: `serve` watches `FixEdge::run`'s result: a listener that ends (an accept error the FIX edge does not treat as transient) is reported on standard error and in `diag/`, with `FixEdge::accept_errors()` for the count of transient ones (!101 re-check), and `FixEdge::adl_without_side()` (review of !118) |

### 3.3 Edges

| Id | Size | Owner | Slice | Depends on | Acceptance |
|---|---|---|---|---|---|
| XM4-10 | M | IMP-02 | FIX sessions in `xynthex-fix`: `AcceptorRegistry` with `SessionLookup`, logon checked against the declared account, session open and close mapped to `SessionOpen` and `SessionClose` | 02, 07a, 09; `ironfix-*` 0.5.2 published (0.5.1 was the planned release; the lock holds 0.5.2) | IronFix.md reuse items 1, 2 and 4. Logout, disconnect and heartbeat timeout each send one `SessionClose` (CORE 7.3); Xynthex detects the close itself (UP-9 fallback). Socketless tests over `serve_stream`. The gateway runtime is separate from the simulated clock (IronFix.md gap 1). No credential reaches a record. **Built:** the crate `xynthex-fix` on `ironfix-*` 0.5 (0.5.2): `FixEdge` with its own accept loop (`max_connections`) and the connection task `serve_connection`; `CompIdLookup`, the `SessionLookup` from the CompID list per account to `XYNTHEX`; `FixApp`, whose `from_admin` acts on a Logon only in the task that owns the connection context (`try_with`), refuses a Logon without 141=Y, numbered above 1 or with `HeartBtInt` out of bounds (`Unsupported`) before any push, authenticates `Username` and `Password` through the gateway's `Credentials`, calls `Registry::logon` and waits for the pairing within `open_wait` (`PendingLogon::wait_timeout`; on expiry `RunEnded` if `Registry::is_ended`, else `SessionLimit`); `to_admin` puts `CashDecimals (20017)` and `XyzQuantum (20018)` on the Logon response; the dictionary extension of the Logon; one close per connection from `serve_stream`'s `Err` or `wait_closed` and `close_reason()`. No `MessageStore`. Fixtures (socketless, real core): `fix_logon_ok`, `fix_logon_bad_password`, `fix_logon_over_limit`, `fix_logon_open_wait_expired`, `fix_logon_duplicate_while_live`, `fix_logon_no_reset`, `fix_close_reasons`, and a logon after the run end (`RunEnded`). The run end Logout (`RunEnded`), the slow consumer and operator closes, and the `gateway.jsonl` lines wait for the hub's sealed notice to the edges, the outbound queues (XM4-09) and the `diag/` writer (!99) (!108, merged with XM4-11) |
| XM4-11 | M | IMP-02 | FIX order entry: the inbound messages of XM4-02 to commands, and core outputs to FIX responses | 07b, 10 | the XM4-02 mapping, with one fixture per message. Inbound validation under `ValidationPolicy::Reject` (IronFix.md reuse item 5): a malformed message is rejected at the edge and never taped. Each accepted application message becomes exactly one ingress item. Prices and quantities follow edge rule 5 **Built (11a, !108):** inbound `D`, `F`, `G` to one core command each, with the S2 to S5 edge rejects untaped (`xynthex_fix::inbound`: instrument by `SecurityID` or `Symbol` in the released view of the account's feed, `ClOrdId` as a decimal `u64`, prices as exact tick multiples converted in `u128` with exact rendering past 2^96, references through the session's `ClOrdId` map from its `Accepted` records); outbound `8` and `9` rendered from the stored record (`xynthex_fix::outbound`), edge rejects as `8`, `9` or `j` without `AccountSeq`; the dictionary extensions and the published `crates/xynthex-fix/dict/xynthex-fix44.xml` (generated, checked current by a test; `AccountSeq` optional in it, since an edge reject `8` has none); `ValidationPolicy::Reject`. Fixtures on the real core through the connection task, every received message validated against the published dictionary (fix_8_required_fields). The S1 names come from the shared `xynthex_gateway::s1` (`Reason::text()`, `name:suffix`); the FIX edge keeps only its `OrdRejReason` and `CxlRejReason` codes. A report's response form goes live to the requesting session only, and the owner sees the unsolicited cancel (12.7). **11b:** recovery `U1`/`U2`, liquidation `U3`, ADL reports. **Built (11b, !118):** the dictionary's `U1` to `U3` and ADL fields (published file regenerated), `U1` answered by the connection task through the account store's `ReplayCursor` (1,000 per answer, the gap and end `U2`, `PossResend` and `AccountReportReqID`), `AdlClose` as an `8` and `Started`/`Ended` as `U3`; fixtures fix_u1_replay_as_of, fix_u1_gap, fix_u1_large_store on the core, fix_8_adl, fix_u3_liquidation, fix_u2_markers, fix_8_liquidation_order at the edge; end to end on the core in the `rm3` gate binary (`support/fix_live_liquidation.rs`): the live liquidation of 09d with a FIX session open on the account, `U3` `Started` and `Ended` (`ClosedCovered`), the plan's `L<n>` orders and their `U1` replay, and without the fund the account's ADL closes (`ClosedByAdl`); readings in gateway.md 12.8. Pending an upstream hold on the Logout reply (IronFix, draft with the team lead): the ordering test, an order followed at once by `Logout` gets its `8` before the Logout reply (gateway.md 12.3); until then the `8` is recovered from the store |
| XM4-12 | S | IMP-02 | FIX instrument definitions, as fixed by XM4-02 | 10 | a client can list every listed instrument with tick, lot and multiplier (IronFix.md gaps 4, 5); listings and expiries of the X-M3 lifecycle update the list. **Built:** `xynthex_fix::definitions` (`x` read, `y` and `f` rendered as 12.5), the `ViewSource` definitions and subscription (`HubRequest::View`, `HubRequest::Subscribe`), the connection task's subscription with renewal on a drop, the dictionary's `969`, `20014`, `20016` in `y`'s group, `Text` on `y` and `Currency` as a string; fixtures on R-M2 and, in `make gate`, the R-M3 lifecycle through the hub's released view; readings in gateway.md 12.5. **Later item** (review of !120): a definitions-only subscription kind in the hub, so a FIX definitions subscriber neither receives every book delta nor counts as a full feed subscriber |
| XM4-13 | M | IMP-01 | SBE market data in `xynthex-sbe`: codecs generated in `build.rs`, and the publisher for incremental, snapshot and instrument definition messages | 03, 09; `ironsbe-*` 0.8.0 published | IronSBE.md reuse items 1, 2 and 5, on the `ironsbe-transport` TCP connection (gateway.md 13.5.1; not `ironsbe-server`). Timestamps are simulated times set at encode. A reader built on the generated decoders rebuilds every book equal to the hub replica at each sequence. The publisher sends no ingress item Built (!116): `crates/xynthex-sbe`, the schema and codecs from `build.rs`, frames with a `BookDelta` in parts within the frame limit, the sans IO market data session, a reader on the generated decoders and the TCP server on `ironsbe-transport`; `xynthex-scenarios` tests: the SBE stream rebuilds the view, a mid run subscription, loopback neutrality with 0, 1 and 3 subscribers, the connection rules. `serve` starts the edge on an `sbe_md` listener (!148) |
| XM4-13b | M | IMP-02 | SBE order entry in `xynthex-sbe` through the IronFix `FixpAcceptor`: FIXP establish and terminate mapped to `SessionOpen` and `SessionClose`, the XM4-03 order entry messages to commands, and core outputs to SBE responses | 03, 07b, 09, 13; the IronFix release that carries IronSBE.md issue 12 | `docs/design/gateway.md` 5.6. The establish names a declared external account; cancel on disconnect as for FIX; no session resume across a venue restart (IronFix.md gap 7). Each accepted application message becomes exactly one ingress item. Socketless tests Built (!143): FIXP order entry on the IronFix `FixpAcceptor` (negotiate, establish, requests, reports, recovery, closes, a capped accept loop), templates 100 to 124 in the schema, requests to commands and records to SBE reports |
| XM4-14 | M | IMP-01 | WS and REST server in `xynthex-ws`: subscriptions, snapshot and sequenced deltas, queries | 03, 09 | the XM4-03 protocol. Gap detection and resync by re-subscribe work in a test client. A subscription is edge state and produces no core input (D6). **Built (!109):** `crates/xynthex-ws` (tokio and axum, its own runtime; `xynthex-gateway` stays runtime free): the sans IO session (hello, subscriptions, snapshots in parts, the filtered stream rendered at release ends), the per connection mirror of the released view, the capped accept loop, the authentication deadline, the slow consumer close, heartbeats, the seal, REST from per feed mirrors; the shared golden vectors decoded and encoded in Rust (`tests/vectors.rs`); `xynthex-scenarios/tests/ws_edge.rs`: the JSON stream of an R-M3 run rebuilds the hub's view (I21, I22, I27), observer neutrality with 0, 1 and 3 WS subscribers (I13, I23), the connection rules and REST |
| XM4-15 | S | IMP-02 | WS and REST order entry and account views in `xynthex-ws`: commands through a session, own orders, fills, positions and collateral | 07b, 14 | ADR 0005. Commands reach the core only through ingress. Views are built from committed outputs (execution reports, ledger and collateral outputs) Built (!113): the order entry wire, the S1 reasons from `xynthex_gateway::s1`, record rendering and requests to commands, a wire name and a vector for every core variant (I28); `serve`'s WS edge takes order entry (!138); held hub messages keep their release order (!145) |

### 3.4 Frontend

| Id | Size | Owner | Slice | Depends on | Acceptance |
|---|---|---|---|---|---|
| XM4-17 | M | IMP-02 | Frontend base: the typed client, one wire unit contract with one conversion site, the stream state (live, syncing, disconnected), and the instrument navigator. **Built (!95):** `frontend/` (React and TypeScript on Vite, ADR 0015 and its XM4-17 follow-up): `src/units.ts` the one conversion site, `src/wire` the decode module and golden vectors, `src/store` the keyed store with the 13.7 stream rules, `src/client` two WS connections (market data, orders) with backoff and staleness, the windowed navigator; job `frontend:linux-x86_64` and `make frontend-ci` | 04, 14 | ADR 0005 and the XM4-04 ADR. The navigator lists every listed instrument of every product (vision 2). Store tests use a fake WS client (Option-Chain-OrderBook-FrontEnd.md, "Copy") |
| XM4-18 | M | IMP-02 | Market views: a depth ladder for any instrument, the chain view per expiry, the trade tape, index, marks and funding, simulated time and wall lag shown apart | 17 | Option-Chain-OrderBook-FrontEnd.md and private OptionChain-Simulator frontend gap tables. Published values are shown as published (ECON 2.2 rule 3). One update re-renders one row. **Built (!98):** `frontend/src/ui` ladder (per level bars), chain per expiry, tape, reference panel (index, mark, funding, forward), the clock (simulated time and wall lag apart), the uPlot wrapper with three series; render count tests for the ladder and the chain (ADR 0015, XM4-18 follow-up) |
| XM4-19 | S | IMP-02 | Order ticket, open orders with cancel, positions and collateral | 15, 17 | a human trades as an external participant (vision 3). A rejection shows the core's reason. **Built (!103, follow up !112):** `frontend/src/client/orders.ts` (explicit session open with the cancel on disconnect choice, orders and cancels only on user actions, report recovery with the 1,000 cap), `src/store/account.ts` (reports once per `acctSeq`, open orders of every session with cancel by `OrderId`, positions in lots, collateral by its `seq` in `cashDecimals`, liquidation and ADL, rejections with their S1 name, the run end), `src/wire/orders.ts` and the golden vectors `test/vectors/ws-orders.json`; the JSON forms of gateway.md 13.8.4 fixed |

### 3.5 Exit

| Id | Size | Owner | Slice | Depends on | Acceptance |
|---|---|---|---|---|---|
| XM4-20 | M | IMP-01 and IMP-02 | The R-M4 scenario, the external FIX test client (D12), the external SBE order entry test client, the scripted external run, the neutrality runs, the frontend end to end test, the CI jobs | 00 to 19, 13b (so the IronFix release with IronSBE.md issue 12) | section 6. Built. Part A (!129): the R-M4 scenario (`RFullConfig::rm4`; the gate variant `rm4_reduced(7, 5)`, `rm4_gate_reduced` in the manifest, rule `xynthex-scenario-pm/1`), the external FIX test client (`xynthex-fix-client`), and the gate tests: item 1 paced on a scripted wall at k 60 against AFAP; the scripted external run through `serve_with` on a lockstep scripted wall (golden hash pair, replay, fills matched by `ExecID` against the tape, tier External, `resim` refused; item 5 on a second wall start); the live run with the client in its own process. `k_live` is 60: the reduced variant sustains about k 85 on the M4. The scripted run of items 3 and 5 is lockstepped over loopback through `serve` rather than socketless (team lead, review of !129): it tests `serve` itself, and its admission order is still scripted. Part B: items 5, 6 and 8 (!132); item 4 with a WS reader (!134) and an SBE market data reader (!150) (two paced runs through `serve_with` give the AFAP hashes; each reader's books equal the tape's at its own last release, from a replay; the SBE reader on `serve`'s `sbe_md` edge). Item 7, the frontend end to end test (!139, `frontend/e2e`, `npm run e2e`, CI jobs `e2e-bin:linux-x86_64` then `frontend-e2e:linux-x86_64` with the binary as an artifact): the frontend's own market and order clients against `xynthex-e2e-serve` (the gate variant through `serve_with` on a scripted wall the test steps over stdin) on loopback; the navigator lists every instrument listed by the last release with every product present, every book equals the tape's there (`xynthex_scenarios::observe`), an order session rests, cancels and fills a perpetual order with the open orders, fills, positions and collateral following; the ladder of one instrument of each product is rendered with testing-library in jsdom; a real-browser run is a later item. The full listing nightly (1(c), 5 simulated minutes) is `make gate-rm4-full`, run by the scheduled job `nightly:rm4-full-macos-aarch64` (`NIGHTLY_RM4_FULL=1`), allowed to fail until the margin work lands. Item 9 (!144): the external SBE client (`xynthex-sbe-client`, IronFix FIXP initiator over IronSBE) on the gate variant through `serve_with` on the lockstep wall, against `serve`'s own SBE order entry edge and SBE market data (the client reads its instruments from the definitions there); its non-vacuity (fills matched by `ExecID` per `SessionId` against the tape, a taped `QuantityOutOfRange` rejection, a Terminate then a fresh Negotiate and Establish accepted with one close per open, item 3's open, `n_ext` session inputs, close, tier External and `resim` refused, a stored golden pair) is gated on that lockstep run; the live own-process run reports, as item 2's does. |

### 3.6 Order and parallelism

Dependencies, as in the tables (an arrow points to the slice that needs
the other):

```
XM4-00 -> 20
01 -> 02, 03, 05, 07a
02 -> 10
03 -> 13, 13b, 14
04 -> 17
05 -> 06, 08, 16
06 -> 07a, 08, 09, 16
07a -> 07b, 08, 09, 10, 16
07b -> 11, 13b, 15, 16
08 -> 16
09 -> 10, 13, 13b, 14, 16
13 -> 13b
13b -> 20 (and, through 13b, the IronFix release with issue 12)
10 -> 11, 12
14 -> 15, 17
15 -> 19
17 -> 18, 19
01 to 19 (13b included) -> 20
```

IMP-01 follows the runtime spine: 01, 04, 05, 06, 07a, 08, 09, 13, 14,
16. IMP-02 follows the numbers, money and agents spine: 02, 03, 07b, 13b,
10, 11, 12, 15, 17, 18, 19. Both share 20. The spines meet at 07a and
07b (sessions and admission), at 09 (the hub every edge uses) and at 14
(the protocol the frontend consumes). While IMP-01 builds 05 and 06,
IMP-02 writes 02 and 03.

### 3.7 Open items carried between slices

| Item | Why open | Owner | Carried by |
|---|---|---|---|
| The driver's status notice to the hub (lag, `k`, late count; gateway.md 3.3, 6.1) | deferred in XM4-09: the hub has no lag or `k`, so the WS `runStatus` is not sent and `/api/v1/run` has no `k` or `lagNs` (gateway.md 13.8.3, XM4-14) | the gateway (XM4-09's author) | XM4-16, which wires the paced driver to the hub in `serve`: the driver pushes the notice, the hub keeps the last one and answers it in `HubStatus` and to subscribers, and `xynthex-ws` sends `runStatus` and fills `/run`; the frontend's clock already shows it (XM4-18) |

## 4. Upstream issues

The rule is "released before merge" (vision 4.8): an upstream change is
used only from a published release. The crosswalk has one edge item,
N-IF1 (UP-9); it has no IronSBE item.

| Id | Status for X-M4 | Gates | Fallback used |
|---|---|---|---|
| UP-9, N-IF1 (IronFix: injectable clock for `SendingTime`, close notification with the session id) | not blocking (D9) | XM4-10 only if D9 chooses to wait: then the IronFix release that contains it | Xynthex detects the close (CORE 7.3, CORE 13). `SendingTime` stays wall time and goes to `diag/` only |
| IronFix.md issue 2 (sans-IO acceptor driver) | not needed | none | `serve_stream` over an in-memory duplex stream |
| IronFix.md issue 4 (published typed messages) | not needed | none | `generate_views` in a Xynthex `build.rs` (IronFix.md reuse item 6), or raw tag lookup |
| IronFix.md issue 6 (registry routing by `BeginString`) | not needed | none | one FIX version (D2) |
| IronFix.md issue 8 (inbound rate limiting) | not needed | none | the core's rate limits (vision 4.7, ADR 0008) and the bounded ingress queue |
| IronSBE.md issues 1 to 3 (group dimension, composites, presence) | not needed | none | the Xynthex schema stays inside reuse item 1 |
| IronSBE.md issue 7 (packet layer and multicast publisher) | needed only if D11 chooses multicast | XM4-13, then the IronSBE release that contains it | framed TCP on `ironsbe-transport` 0.8.0 (gateway.md 13.5.1) |
| IronSBE.md issue 12 (IronFix FIXP on `ironsbe-core` 0.8) | needed (D3 (b)) | XM4-13b, then the IronFix release that contains it | none: XM4-13b waits for the release |

Baseline releases, both published on crates.io (inventories, queried
2026-11-01): `ironfix-*` 0.5.1 gates XM4-10 to XM4-12; `ironsbe-*`
0.8.0 gates XM4-13. `ironfix-fixp` 0.5.1 depends on `ironsbe-core`
0.7.1, so the two lines are not mixed in one session edge without
issue 12.

## 5. Sibling crates

| Crate | Role in X-M4 | Constraint |
|---|---|---|
| IronFix | the FIX session and codec layer of `xynthex-fix` | edge only (vision 4.4). Published releases only. Wall `SendingTime` is not a record field (CORE 12) |
| IronSBE | schema codegen and codecs, and the framed TCP transport (`ironsbe-transport`, not `ironsbe-server`; gateway.md 13.5.1), for `xynthex-sbe`: market data and, through the IronFix `FixpAcceptor` (issue 12 released), order entry | edge only. The schema obeys IronSBE.md reuse item 1: standard header, 4 byte group header, little endian, plain primitive composites |
| fauxchange | design reference: its FIX gateway and WS subscription manager as patterns | never a dependency (ADR 0001). A copied piece carries the source commit (CORE 15) |
| Option-Chain-OrderBook-Backend | reference for the WS message shape | not a dependency (its inventory, "reuse") |
| Existing frontends | reference for the ideas listed in their inventories | the new frontend is built from scratch (vision 5, ADR 0005) |
| market-maker-rs, arbitrage-rs, margin-rs | unchanged from X-M3 | agents stay in process (vision 4.4) |
| tessera-rl | none | X-M5 |

## 6. Exit gate

X-M4 is done when all of the following hold on the merged code. The gate
parameters (`k`, the duration, `n_ext`, `n_fill`, `n_msg`, `lag_max`)
are declared in the R-M4 gate configuration and are at least 1 where
they are counts.

1. **Paced mode in the driver.** R-M4 is the X-M3 full set scenario
   (the instrument and agent set of R-FULL in the X-M3 plan, on the
   real ECON 3.6 calendar), shortened to the declared duration, with
   in-process agents only. Its margin rule depends on XM4-00's outcome:
   `xynthex-scenario-pm/1` if XM4-00 meets its acceptance, the D4
   fallback `xynthex-m2/1` otherwise. It runs in the driver's paced mode at
   the declared `k`, and under AFAP, with the same seed. Both runs give
   the same input and output hashes (CORE 4, CORE 9 item 5).
   Not vacuous: on a scripted wall source, the paced run waits for
   each event's wall instant (its scripted wall duration is at least
   its simulated duration divided by `k`), and the lag report exists
   in `diag/` (CORE 4.3). On the real clock the lag is reported, not
   gated: CI hosts are shared and loaded, so a wall bound there would
   be flaky. `lag_max` applies to the scripted run only.
   Evidence: a test in `xynthex-scenarios`, in both CI jobs.
2. **An external FIX client trades.** A FIX client in its own process
   (D12) connects over TCP loopback to a paced R-M4 run, logs on, reads
   the instrument definitions, and sends new orders, a cancel and a
   replace. The run is sealed by a class 0 stop.
   Not vacuous: the client gets at least `n_fill` fills against
   in-process agents, with at least one on a linear book and one on an
   option leaf (the two backends of CORE 8.1), and at least one taped
   admission rejection. The fills the client received equal the fills of
   its session in the output tape.
3. **The external tape replays.** `xynthex replay` under AFAP on the run
   of item 2 gives the recorded output hash (CORE 11 item 1, vision
   4.2), in the same pipeline and on the build that recorded it. For
   both architectures, a scripted external run (socketless, or
   lockstepped over loopback through `serve`; a scripted wall source and
   a scripted admission order, as in item 5) is
   recorded live inside the test in both CI jobs and replayed; only
   its input and output hashes are stored, as for the X-M2 goldens.
   No tape file is stored in the repository: replay refuses a tape
   whose core fingerprint differs (CORE 10.3), and the fingerprint
   covers the core source trees, so a stored tape would be refused
   after any core change. A core change that moves the hashes updates
   them in the same MR.
   Not vacuous: the tape has a `SessionOpen`, at least `n_ext` inputs
   owned by a session and a `SessionClose`; the manifest records
   external participants and tier `External`; `xynthex resim` refuses
   the run (CORE 11 item 2).
4. **Observer neutrality for subscribers.** R-M4 of item 1 runs paced
   twice: with no subscriber, and with a WS reader and an SBE reader
   subscribed to every instrument. The input and output hashes are equal
   in both runs and equal to the AFAP hashes (CORE 9 item 6, CORE 1).
   Not vacuous: each reader received at least `n_msg` messages, and the
   books it rebuilt equal the hub replica at the last sequence.
5. **Transport timestamps are excluded.** Two socketless runs (or
   runs lockstepped over loopback through `serve`) with a scripted wall
   source and the same scripted admission order, but
   different FIX `SendingTime` values and socket timings, give the same
   input hash (CORE 7.3; vision 7, M1 requirement 1). Replay of item 3
   passes with `diag/` deleted.
   Not vacuous: `diag/` of the two runs differs.
6. **The ledger reconciles to zero** in every currency after every
   input of the item 2 run, with the external account included (ECON
   10). Not vacuous: the external account has at least one fill and one
   fee posting.
7. **The frontend shows all books.** In an end to end test against a
   paced R-M4 run, the frontend's navigator lists every instrument
   listed at the test instant, and for each one the frontend client
   holds a book equal to the hub replica. A browser test renders the
   ladder of one instrument of each product: spot, a future, the
   perpetual, a call and a put.
   Not vacuous: the listed count equals the count of the X-M3 full set
   in the manifest, and no product has zero instruments.
8. **Edges stay at the edge.** The dependency test of section 2 rule 1
   passes on the resolved graph. Every `ironfix-*` and `ironsbe-*` crate in
   `Cargo.lock` is a published release, with no `[patch]` (vision 4.8).
   The `serve` entry opens no outbound connection (vision 9, ADR 0012).
9. **An external SBE client trades (D3 (b)).** An SBE client in its own
   process, on the IronFix FIXP initiator over IronSBE, connects over
   TCP loopback to a paced R-M4 run, negotiates and establishes on a
   declared external account, and sends new orders and a cancel. The
   run is sealed by a class 0 stop and its tape replays as in item 3.
   Not vacuous: the client gets at least one fill against in-process
   agents and one taped admission rejection; the fills it received equal
   the fills of its session in the output tape; a terminate followed by
   a new establish on the same account is accepted by the core
   (`docs/design/gateway.md` 5.2 and 5.6).

The live socket run of items 2 and 3 is recorded once per pipeline;
its hashes are not stored, because an external run differs on every
execution (CORE 7.3). Only the scripted run of item 3 has stored
hashes.

## 7. Decisions

Open questions. Each is closed by the owner or by the design slice
named in section 3.1, before the slices that depend on it.

| Id | Question | Options | Recommendation |
|---|---|---|---|
| D1 | Crate layout for the edges | (a) `xynthex-gateway`, `xynthex-fix` and `xynthex-sbe`, with paced mode and ingress in `xynthex-driver`; (b) one `xynthex-gateway` crate with a feature per protocol; (c) one crate per protocol plus a hub crate | decided by Joaquin 2026-11-12: "usa IronFIX, IronSBE y crea un crate para WS". Read as: `xynthex-fix` on IronFix, `xynthex-sbe` on IronSBE, a separate `xynthex-ws` for WS and REST, `xynthex-gateway` for the registry, ingress handles and hub; paced mode and ingress in `xynthex-driver` (close to (c); section 2) |
| D2 | FIX version and message set | (a) FIX 4.4, order entry (`D`, `F`, `G`, `8`, `9`, `j`) plus instrument definitions; (b) FIX 5.0 SP2 over FIXT.1.1; (c) (a) plus FIX market data (`V`, `W`, `X`, `Y`) | closed by XM4-02 (gateway.md 12.2): (a), FIX 4.4 on the `AcceptorRegistry`; order entry `D`, `F`, `G`, `8`, `9`, `j`; definitions `x`, `y`, `f`; Xynthex `U1`, `U2` for report recovery. `q` waits for the core's `MassCancel` |
| D3 | SBE scope | (a) market data only; (b) market data and order entry through the IronFix `FixpAcceptor` | decided by Joaquin 2026-11-12: (b). SBE order entry is slice XM4-13b, gated on the IronFix release with IronSBE.md issue 12; sessions are protocol neutral (gateway.md 5.6); message design is XM4-03's (done: gateway.md 13.6). Vision 4.4 needs no deferral note |
| D4 | How a class 0 `SessionOpen` from ingress is admitted | (a) at `t_adm` like any item, as class 0 of that instant; (b) at `t_adm` as a class 3 input, amending CORE 2.2 | closed by XM4-01 (gateway.md 4.3, 5.2, 9): (a), with no latency on the open; `t_last` is the queue watermark. CORE 2.2 keeps its table; CORE 7.3 is amended |
| D5 | Ingress queue full | (a) the edge rejects the message to the client, nothing is taped; (b) the edge blocks the session's reader; (c) the session is closed | closed by XM4-01 (gateway.md 8.1): (a), with the rejection counted in `diag/`, a reserve for closes and run control, and a per-session in-flight limit |
| D6 | Are market data connections core inputs | (a) no: a subscription is edge state, and only order entry sessions send `SessionOpen`; (b) yes, every connection opens a session | closed by XM4-01 (gateway.md 8.4): (a) |
| D7 | Outbound delivery to external sessions | (a) sent at commit, with only the real network delay; (b) delayed by a declared simulated latency, as for agents (CORE 5.3, 5.5) | closed by XM4-01 (gateway.md 6.2, 6.3): (b) for market data, through declared external feeds released by class 4 events; (a) for a session's own execution reports |
| D8 | Accounts, authentication and run control | (a) accounts, credentials and an operator role declared in the run configuration; FIX logon by CompID and password, a token for WS and REST; (b) an identity service with JWT, as in the reference backends | closed by XM4-01 (gateway.md 7): (a). External accounts with endowment, fixed inbound latency, session limit and cancel-on-disconnect default in the manifest; credentials, operator token and listeners in the gateway configuration, never recorded |
| D9 | UP-9 | (a) do not wait: Xynthex detects closes, `SendingTime` stays wall time; (b) wait for an IronFix release with the injectable clock | (a): the fallback is already the design (CORE 7.3, CORE 13), and transport timestamps are never recorded. Session part closed by XM4-01 (gateway.md 5.5): Xynthex detects the close; the `SendingTime` part is XM4-02's. `SendingTime` part closed by XM4-02 (gateway.md 12.9): wall time from IronFix, to `diag/` only; `TransactTime (60)` carries simulated time |
| D10 | Frontend location and stack details | (a) `frontend/` in this repository with its own CI job on Linux; (b) a separate repository | decided by Joaquin 2026-11-10: (a). State, charting, build and test tooling are fixed by ADR 0015 (XM4-04) |
| D11 | SBE transport | (a) framed TCP from IronSBE, snapshot on subscribe; (b) UDP multicast with snapshot and recovery channels | closed by XM4-03 (gateway.md 13.5.1): (a), framed TCP from IronSBE 0.8.0 with snapshot on subscribe, on `ironsbe-transport` connections driven by `xynthex-sbe` rather than `ironsbe-server`, whose per session outbound queue is unbounded and cannot carry the slow consumer policy (gateway.md 8.3) |
| D12 | The external FIX client of the gate | (a) the IronFix `Initiator` in a separate process; (b) (a) plus a client on another FIX engine, reported but not gated | (a) for the gate. (b) is useful evidence of interoperability and adds a dependency outside the workspace. Closed by XM4-20, which builds the gate client |

## 8. Gate record and what is carried forward

Every item of section 6 holds on main at d493ac18 (2026-11-14, after !150). Not
a release: no tag, no version change.

| Item | Evidence | MRs |
|---|---|---|
| 1 | paced R-M4 gate variant on a scripted wall at k 60 against AFAP, under `xynthex-scenario-pm/1` (XM4-00) | !89, !129 |
| 2 | the live run with `xynthex-fix-client` in its own process | !129 |
| 3 | the scripted external run lockstepped through `serve`, golden pair, replay, `resim` refused | !129 |
| 4 | two paced runs with no subscriber and with a WS reader and an SBE market data reader give the AFAP hashes; each reader's books equal the tape's at its last release | !134, !150 |
| 5, 6, 8 | transport timestamps excluded, the ledger reconciles, edges at the edge | !132, !147 |
| 7 | the frontend end to end test (`frontend/e2e`) | !139 |
| 9 | the external SBE client on `serve`'s SBE order entry and market data | !143, !148, !144 |

Runs on d493ac18, on an Apple M5 Max (18 cores, 128 GiB, macOS 27.2),
release toolchain of `rust-toolchain.toml`, own target directory:
`make ci` passed in 1,239 s from a cold target; `make gate` passed in
141 s after it (16 gate tests, then the live FIX and SBE runs alone).
The full listing nightly (1(c), `nightly:rm4-full-macos-aarch64`,
allowed to fail) passed in 339 s on `m4-runner` (M4) in scheduled
pipeline 8752, at ad6422c8; !150 changed only a test after it.

Not closed by this record, stated as they are:

- Item 7's ladder is rendered with testing-library in jsdom; a real
  browser run is a later item.
- The SBE market data server can send a `Heartbeat` before `MdLogonAck` when the
  hub's answer to the logon takes over 1 s (`crates/xynthex-sbe/src/session.rs`,
  `on_tick`; a review note on !150); noted for later.
- XM4-00b stays unscheduled and unowned.
- ADR 0015 (XM4-04) is still `proposed`; accepting it is the owner's.
