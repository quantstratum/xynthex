# Core sequencer, clock, agents, routing and tape

Status: proposed (M1, DES-CORE), round 2. Pending consensus of
COORDINATOR, REVIEWER and REVIEWER-2.

Inputs: `docs/plan/vision.md` (sections 4.1 to 4.4, 4.7, 4.8, 7 "M1
requirements", 8), ADR 0001 to 0006, and the inventories in
`docs/design/inventory/`. Upstream line, as pinned in vision 4.8:

| Repo | Revision |
|---|---|
| OrderBook-rs | `54df8eb`, main 4 commits after 0.15.0 |
| Option-Chain-OrderBook (OCOB) | `74e93ec`, 0.14.0 |
| pricelevel | 0.10.2 |
| OptionStratLib (OSL) | 0.23 |

Unless a citation names another repo, `file:line` references point into
those revisions. This document is design only.

Scope boundary with DES-ECON (`docs/design/economics.md`): DES-ECON defines
instruments, index, marks, TWAP, settlement, funding and the ledger. This
document defines where those components run, when they are invoked and
which determinism rules they must follow. It does not define their
formulas.

## 1. Overview

```
                    driver (single thread)                                core (pure state machine)
 +-----------------------------------------------------------+     +------------------------------+
 | scheduler: event queue keyed (t, class, sub, ins)         |     | router -> books              |
 | clock mode: AFAP | lockstep | paced                       | --> |   linear: orderbook-rs       |
 | agents (in-process), latency model, fundamental process   |     |   options: OCOB leaves       |
 | ingress: gateway / frontend / RL controller (edge queues) |     | order table, admission       |
 +-----------------------------------------------------------+     | lifecycle, reference, ledger |
          |  CoreInput {seq, t, kind}  (write-ahead to tape)       +------------------------------+
          v                                                                 | CoreOutput {seq, sub, event}
     input tape  <---------------- same seq ----------------------->  output tape + hash
                                                                            |
                                                         fan-out (MD to agents, WS/SBE/FIX edge)
```

- The **core** is a deterministic state machine. It takes one `CoreInput`
  at a time and returns an ordered list of `CoreOutput`s. It holds the
  books, the order table, admission checks (rate limits, risk), lifecycle
  state, reference prices and the ledger. It never reads a clock, never
  draws randomness and never spawns or waits on threads.
- The **driver** decides what the core sees next. It owns the event queue,
  the clock mode, the in-process agents, the latency model, the
  fundamental process and the edge ingress queues. Every core input it
  produces is assigned a sequence number and written to the input tape
  before the core executes it.
- **Fan-out** consumes the output stream after it has been committed:
  market data to agents (through the driver, with latency) and the network
  edge (M4). Fan-out never writes into the core. Anything it sends back has
  to come in through ingress like any other input.

The driver and the core share one OS thread. Gateway sessions, the
frontend server and output publishers run on other threads and talk to the
driver only through bounded queues (section 7.3).

## 2. Scheduler (vision 4.1)

### 2.1 Event queue and order key

Every pending event carries a total order key `(t, class, sub, ins)`:

- `t: SimTime`, in nanoseconds on the simulated calendar (section 3);
- `class: u8`, the same-instant class (table below);
- `sub: u8`, the fixed sub-step within class 2, and 0 in every other
  class;
- `ins: u64`, a global insertion counter. The scheduler increments it on
  every push, and in lockstep moves it past the block a decision
  delivery reserves (section 4.2); a controlled agent's arrivals take
  values of that block and do not move it.

All four keys are integers, and `ins` is unique, so no two events compare
equal. The queue is a binary heap on that key, which makes pop order fully
specified; ties are never resolved by heap layout. Every push happens either
while an event is being dispatched, in dispatch order, or at ingress, in
recorded arrival order (section 7.3), or in lockstep at a `submit` (with
values reserved during dispatch) or at the controller's `end` (outside
dispatch; `docs/design/lockstep.md` 4.1 and 6). The value of `ins` is
therefore a function of the prior history and the taped outside inputs,
and the history is reproducible.

### 2.2 Authoritative same-instant order

This table is the only definition of what runs first within one instant.
DES-ECON section 14 refers to it, and nothing else defines this order.

| Class | Sub | Events | DES-ECON |
|---|---|---|---|
| 0 Control | | run start and stop, config changes, clock mode and speed changes, `SessionOpen`. Never adds, removes or changes a resting order, and never posts to the ledger. | |
| 1 Fundamental | | fundamental process step at `t` (ADR 0006) | 14.1 |
| 2 System | 1 | index update | 4; 14.2 |
| | 2 | TWAP fixings: the last fixing of expiry `T` is the index published at `T` | 7; 14.3 |
| | 3 | marks: spot, futures, perp, then options | 5, 6; 14.4 |
| | 4 | perp premium sample | 15.1; 14.5 |
| | 5 | funding | 15; 14.6 |
| | 6 | expiry of `T`: halt and cancel the resting orders of expiry `T`, then the settlement price `A_T`, futures, options, and close | 9 steps 1 to 5; 14.7 |
| | 7 | listings, rolls and strike refresh, including the initial listing at `t_0`; each new instrument gets a seed mark (rules 8 and 9; economics.md 5.1) | 3.6 to 3.9, 9 step 6; 5.1; 14.8 |
| | 8 | collateral views | 11; 14.9 |
| | 9 | liquidation: cancel the resting orders of every due account; then, for each due account in `AccountId` order: the spot sale, the margin-rs plan with no latency, insurance draw, auto-deleveraging (ADR 0014) | 11; 14 |
| 3 Arrival | | order commands from agents and external sessions; `SessionClose` (cancel on disconnect); GTD eviction | 14.10 |
| 4 Delivery | | market data, execution reports and timers delivered to agents; agent wakeups; releases of external market data feeds to the gateway hub (`docs/design/gateway.md` 6.2). Driver only. | 14.10 |

Rules that follow from the table:

1. **Fundamental before sampling.** The index sampled at `t` from source
   `fundamental` is `I_t = S_t` (DES-ECON 4).
2. **Samples see the books before `t`.**
   - Outside class 3, a book changes only in two sub-steps: in 2.6, and
     there only for the instruments of expiry `T`, after their last
     fixing (2.2) and their last mark (2.3); and in 2.9 (ADR 0014), which
     runs after every sample, mark, funding, settlement, listing and
     view of the same `t`.
   - Every class 2 sample at `t` (sub-steps 2.1 to 2.8) therefore sees
     the books produced by the events with time `< t`, the 2.9 inputs of
     earlier instants among them.
   - A position "open at the funding instant" (ADR 0003) is the position
     after every event with time `< t_f`. A liquidation at `t_f` runs
     after the funding of `t_f`.

   The property keeps its name and holds as amended. Until X-M3 the only
   such sub-step was 2.6 (the M2 rule).
3. **Settlement after the last fixing.** Settlement (2.6) runs after the
   fixing of `I(T)` (2.2).
4. **Funding before settlement, settlement before listings.** Collateral
   views (2.8) come after them, so they reflect the marks, funding and
   settlement of the same `t`. Liquidation (2.9) comes last and reads only
   those views.
5. **One input per sub-step.** Each class 2 sub-step is one core input per
   instant that has work for it.
   - **Sub-step 2.3 (marks):** processes instruments by kind first (spot,
     futures, perp, options), then in `InstrumentId` order within a kind.
   - **Sub-step 2.9 (liquidation):** processes accounts in `AccountId`
     order (ADR 0014). It is one core input per instant with at least one
     due account, and it carries no payload: the due set is core state.
     Only the phase 1 cancels follow `AccountId`, `InstrumentId`, then
     `OrderId`. Within one account's pass the order is: the spot order,
     then the plan orders in the plan's execution order, then the
     auto-deleveraging closes by `InstrumentId` (section 8.3.4).
   - **Every other sub-step:** processes instruments in `InstrumentId`
     order.
   - **Why marks group by kind:** ids are dense in listing order (section
     7.1). The initial listing order is spot, futures by expiry, perp, then
     options by expiry, strike and call before put (DES-ECON 3.1). Rolls
     and strike refresh take the next ids (rule 9), so plain
     `InstrumentId` order no longer processes the kinds in mark order
     after a roll, and within options it is no longer expiry order. The
     mark forward of each option expiry is therefore computed once per
     mark event, in ascending expiry order, after the futures and perp
     marks and before any option mark (DES-ECON 6.3).
6. **Classes 0 to 3 become core inputs.** Class 4 events invoke agents and
   never reach the core directly.
7. **The same-instant order never runs backwards.** Every push has a key
   greater than the key being dispatched:
   - an agent's command arrives at least 1 ns after its decision
     (section 5.4);
   - ingress admits at least 1 ns after the last dispatched event of
     any class, the queue watermark (section 7.3);
   - deliveries and timers are class 4, pushed at their own `t` or later;
   - a liquidation input is pushed at `(t, 2, 9)` while the 2.8 input of
     the same `t` is being dispatched (ADR 0014): `(t, 2, 9)` is greater
     than `(t, 2, 8)`.

   Replay checks that `(t, class, sub)` never decreases from one input to
   the next (section 10.3).

8. **Seed mark at listing.** Sub-step 2.3 has already run when an
   instrument is listed in 2.7, so without a seed its first mark would wait
   for the next mark instant. Instead, 2.7 publishes a deterministic seed
   mark for each instrument it lists, in `InstrumentId` order, so futures
   come before the options of the same expiry:
   - **Definition:** the seed is a pure rule 3 model mark, read from no
     book, as defined in economics.md section 5.1:
     - futures: `F_model`, the index plus the declared carry;
     - perp: `I_t`;
     - options: the core Black-76 (section 8.5) on `F_model`, with
       `sigma_mark` from the fundamental source.
   - **Recording:** the seed is published as that instrument's mark at `t`,
     before 2.8, with method branch `seed`.
   - **Effect:** the instrument is `Active` and has a mark from the end of
     2.7 on. The collateral views at `t` (2.8) and every arrival from
     `t + 1 ns` on can price it: the earliest agent order is a reaction to
     the listing delivery, so it carries the 1 ns floor of rule 7.

   The next regular mark instant replaces the seed through 2.3.

9. **Lifecycle order at one instant (X-M3, DES-ECON 3.8 to 3.10).** With
   `lifecycle.listing = grid`, a settlement instant `T` has one 2.6 input
   and one 2.7 input:
   - **2.6:** settles the instruments of expiry `T` (rule 3), then
     releases their state in `InstrumentId` order: the book, the reference
     state and the closed positions (DES-ECON 3.10). The slot, its spec
     and the status `Expired` stay. Release emits no output.
   - **2.7:** lists, in this order, each instrument taking the next
     `InstrumentId`: the new future, if a future settled at `T`; the
     options of the new expiry by strike, call before put; then the
     strikes a refresh due at `T` adds, by expiry, strike, call before
     put. Seed marks (rule 8) follow the same order.
   - **A refresh instant with no settlement** (when
     `strikes.refresh_interval` is shorter than a calendar day, or before
     the first settlement of the run) has a 2.7 input alone. It may list
     nothing: the schedule follows from the config, not from the index.
   - **What the input carries:** the 2.7 input is the scheduled instant
     and nothing else. The core derives the listings from its own state:
     the calendar, the listed expiries and the index published at `T`
     (2.1). The specs of the listed instruments are in the listing
     output. Replay therefore lists the same instruments from the same
     inputs (section 7.2).
   - **Books and samples:** a listing creates an empty book after every
     sample of `T`, and a release drops a book that 2.6 has already
     emptied. Rule 2 holds as amended by ADR 0014: no order rests in
     either book, so samples still see the books before `t`.
   - **Initial listing:** the 2.7 input at `t_0` lists the initial set in
     the DES-ECON 3.1 order. With `lifecycle.listing = declared` it is the
     only 2.7 input of the run.

The driver schedules the class 1 and 2 instants, and the scheduled class 0
events, from the configuration. Sub-step 2.9 is the one exception (ADR
0014): it is the first class 2 event scheduled from an output and not
from the configuration. When the collateral views of `t` leave at least
one account due (section 8.3.4), sub-step 2.8 emits a `LiquidationDue`
output, and the driver pushes `(t, 2, 9)` when it routes that output.
Operator control inputs (the stop and speed changes) come in through
ingress (section 7.3), as class 0 events at `t_adm`. So does a
`SessionOpen`, with no latency (XM4-01; `docs/design/gateway.md` 5.2).
The commands and the `SessionClose` of a session are class 3 at `t_adm`
plus the account's declared inbound latency. `t_adm` is above the time
of every event already popped, so these keys never decrease (rule 7),
and the table above keeps its order. A
sub-step with nothing to do at `t` (for example no expiry, or no due
account) produces no input.

### 2.3 Dispatch loop

```
loop:
  drain_ingress()                         // paced with serve only, section 7.3
  next = queue.peek_min()                 // (t, class, sub, ins)
  match clock_mode.wait_until(next.t):    // AFAP: Reached at once; paced: sleep; lockstep: see 4.2
      IngressArrived => continue          // admit it first: it may sort before `next`
      Reached => {}
  ev = queue.pop_min()                    // == next: nothing was pushed since the peek
  if ev is core input:
      seq += 1
      tape.append_input(seq, ev)          // write-ahead
      sim_clock.set(ev.t)                 // book clock, section 3.2
      outputs = core.apply(seq, ev)
      tape.append_outputs(seq, outputs)   // also feeds the output hash
      driver.route_outputs(outputs)       // schedules class 4 deliveries with latency
  else:
      agent.on_event(cx, ev)              // may push class 3 arrivals and class 4 timers
```

Ingress is drained **before** the next event is popped. In paced mode,
`wait_until` returns early when an ingress item arrives. The loop then
admits the item at its `t_adm` (section 7.3: session items at
`max((t_now > t_head ? t_head - 1 ns : t_now), t_last + 1 ns, t_prev)` with `t_head` the
next event's time, operator items at `t_last + 1 ns`)
and peeks again. An admitted item with `t_adm` below `next.t` is therefore
dispatched before `next`. Popping first would let an event at a later `t`
run ahead of an external order admitted at an earlier simulated time.

In lockstep, controller actions are pushed while the driver is paused at a
decision (section 4.2), through the section 5.4 path, not the ingress
queue. They are already in the queue when the loop resumes.

The write-ahead step and the pairing of each input with its outputs follow
the fauxchange turn protocol (fauxchange `ab0eb51`
`src/exchange/actor.rs:21-44`, pattern only).

`core.apply` is total. An invalid input never panics: it produces a reject
output. If an internal invariant breaks (for example a ledger imbalance),
the core emits a `Fatal` output; the driver appends that input's outputs,
seals the tape and stops the run, with no routing and no agent call after
it.

How a run ends (XM2-03). Every end below seals the tape with the run
results of section 10.2 that the driver knows (end reason, last seq, final
`t`), and every end is terminal: a run cannot be resumed. The final `t` is
the time of the last taped input, so replay can check it; class 4 events
never set it.

- **Completed:** the queue is empty. A run with an ingress queue (paced
  `serve`, gateway.md 3.5) never completes this way: with an empty queue
  it waits for ingress, and it ends by a stop.
- **Stopped:** a class 0 stop was applied. Nothing after it is dispatched,
  not even later classes at the same `t`. Calendars push one occurrence at
  a time, so with recurring samples the queue never drains and the stop is
  the normal end.
- **Fatal:** as above.
- **Aborted:** a terminal driver error. Either a router, calendar or agent
  made a schedule request that breaks the order (rule 7, rule 5, or an
  arrival earlier than `now + 1 ns`), or more class 4 events were
  dispatched at one instant than the manifest's run limit allows. Timers
  at `now` stay legal (rule 7); the limit turns an agent that re-arms one
  forever, which would stop simulated time, into a recorded error.

A tape failure is not one of these ends: the tape cannot be sealed. A
failed input append applies nothing and leaves the book clock where it
was. The input is taped with the key the scheduler dispatched, so its frame
header `(seq, t, class, sub)` cannot differ from the dispatched order.

### 2.4 Rules for the core and agents

1. No wall clock. Time comes only from `t`. The disallowed-methods lint
   (section 9) bans `SystemTime::now` and `Instant::now` in core and agent
   crates.
2. No thread scheduling in the core. No locks are contended, because only
   one thread ever calls a book.
3. No iteration over unordered containers on observable paths. Core and
   agent crates use dense `Vec`s indexed by ids, `BTreeMap` or `IndexMap`
   (insertion ordered). `HashMap` and `HashSet` are banned by lint. Upstream
   `DashMap`s are used only for keyed lookup, never iterated by Xynthex.

   **Hasher seed exemption (owner decision, XM2-06b).** The std
   `RandomState` seeds of these upstream lookup maps are the one ambient
   input the core accepts. They are drawn from the OS once per thread and
   only place keys in buckets. The exemption covers exactly:
   - orderbook-rs `order_locations`, `user_orders`, the risk state's
     `counters` and `orders`, the stop order `entries` and the order state
     tracker's `entries` (no tracker is attached);
   - OCOB `SymbolIndex`, `InstrumentRegistry` and the strike range
     configs.

   On the paths the core calls (add, cancel, size-down, order and level
   reads), no upstream code iterates them in an order that reaches a
   result. The audit found one `count()` (`risk.rs:1903`) and a
   snapshot-restore loop the core does not use (`risk.rs:1544`). The
   driver test `hasher_seeds` runs one scenario on threads with different
   keys and requires equal outputs. OCOB `symbol_hash` (`DefaultHasher`,
   not stable across toolchains) is banned. The core's own code still uses
   no `RandomState`.
4. No randomness in the core. Randomness exists only in the driver, as
   keyed streams (section 6).
5. Integer arithmetic in the core:
   - prices are integer ticks, quantities integer lots, money fixed point
     (units per DES-ECON);
   - integer casts do not lose bits silently: the lossy cast lints are
     `deny`, and an audited exception carries an `#[expect]` with a reason;
   - arithmetic is checked, with no silent wrapping. The one exception is
     hash and generator state, arithmetic modulo 2^64 by definition (FNV-1a,
     SplitMix64, xoshiro256++, section 6.1), confined by a CI gate to the two
     files listed in `scripts/wrapping-allowlist.txt`. The same gate accepts
     `overflowing_*`, `carrying_*` and `borrowing_*` only when the overflow
     flag is bound to a name, and the release profile keeps
     `overflow-checks = true`, so native integer operators panic on overflow
     in every build;
   - `f64` is allowed only in functions on the cross-platform allowlist:
     basic IEEE operations (`+ - * /`, `sqrt`, which are correctly rounded),
     and transcendental functions only through the pinned `libm` crate,
     which is a software implementation and gives the same result on every
     target;
   - an allowlisted function must have a golden test on x86_64 Linux and
     aarch64 macOS;
   - `std` transcendental functions (`f64::exp`, `ln`, `powf`, and so on)
     lower to the platform libm and are banned in the core.

   This is what makes tape replay exact across platforms (section 11).
   Consequences:
   - exchange option marks and IV are computed by a Xynthex Black-76 that
     the core calls, in the `xynthex-kernels` crate (section 8.5);
   - OptionStratLib pricing, whose `N(x)` goes through `statrs` and `std`
     `exp` and `ln` (DES-ECON 8.2), runs only in agents and analytics;
   - the fundamental process uses a Xynthex `libm` kernel, also in
     `xynthex-kernels` (section 8.4).
6. Agents may break rules 4 and 5 internally. What they then lose is a
   determinism tier (section 5.6), not correctness of the core.

## 3. Time

### 3.1 Simulated time

`SimTime(u64)` counts nanoseconds since the Unix epoch on the simulated
calendar, which covers years up to 2554. The run's start instant is declared
in the manifest; the default is `2027-01-01T00:00:00Z`. The calendar is
24/7 (ADR 0003).

**Whole milliseconds.** Every instant the driver schedules from
configuration is a whole millisecond (`t mod 1_000_000 = 0`), and config
validation rejects any other value. This covers:

- the run start;
- fundamental steps;
- index, TWAP, mark and premium samples;
- funding instants, expiries and listings;
- `Gtd` deadlines.

DES-ECON states its times in ms (DES-ECON 1); on these instants the two
units agree exactly. Only arrivals and deliveries, which carry latency, use
the sub-millisecond part of `SimTime`.

**Year fraction, defined once.** For two instants `t <= u` in ns:

`tau(t, u) = (u - t) / 31_536_000_000_000_000`

The denominator is 365 x 86,400 x 10^9, giving ACT/365 Fixed per ADR 0003.
The value is the exact rational; its decimal representation and rounding
are DES-ECON's (DES-ECON 2). On whole-ms instants it equals DES-ECON's
`(u - t) / 31_536_000_000` in ms. Agents that need a time to expiry use
this same function, with `t` from `cx.now()`.

`t` never decreases from one dispatch to the next. It may stay the same for
many events in a row.

### 3.2 Book clock

orderbook-rs books read time through `Clock::now_millis()`
(`src/orderbook/clock.rs:31-40`). Xynthex installs one `SimBookClock` on
every book. It is a Xynthex-owned implementation of that public trait, an
atomic millisecond value that the driver sets to `floor(t / 1e6)` before
each core input. Reading it does not advance it. That fixes the `StubClock`
hazard, where each read moves time for every book that shares the clock
(OrderBook-rs.md, Clock and time sources; OCOB.md gap (1)).

Many inputs can carry the same book millisecond. That is harmless, because
priority inside a book is insertion order and the order key already orders
the inputs.

The clock must be installed before any book is created:

| Book type | How the clock is installed |
|---|---|
| Linear (spot, futures, perp) | `OrderBook::with_clock_and_namespace` (`src/orderbook/book.rs:1212-1216`) |
| Option leaves | `UnderlyingOrderBookManager::set_clock` and the per-level `set_clock`, which apply to books created afterwards; existing books keep their clock (OCOB `underlying.rs:1375-1387`, `strike.rs:1194`). The leaf constructor then installs `config.clock` (OCOB `book.rs:426-432`) |

`SimBookClock` is the ManualClock of OrderBook-rs.md issue 1, implemented
in Xynthex. It is proposed upstream as UP-2 so that other consumers can
share it, but Xynthex does not wait for that.

GTD orders: the book checks admission against the book clock, so it uses
simulated ms. Resting GTD orders are removed by a class 3 `EvictExpired`
core input, which the driver schedules at each distinct GTD deadline, a
whole ms. It is a class 3 input because it changes a book (section 2.2,
rule 2). That
makes eviction an explicit, recorded event, the same as
`EvictExpiredOrders { now_ms }` upstream (OrderBook-rs `sequencer/types.rs`).
`Day` TIF is not offered, because the market runs 24/7 (ADR 0003).

## 4. Clock modes (vision 4.3)

The clock mode only decides when, in wall time, each event is dispatched.
It never changes the order key or the core's behaviour. Invariant: **an
input tape replays to the same outputs whatever mode it was recorded in.**
The mode is recorded in the manifest for information only (section 10.2).

### 4.1 As fast as possible (AFAP)

`wait_until` returns at once. The driver pops events back to back. There is
no ingress, so external participants are not allowed in a live AFAP run.
Replay reads the ingress-origin inputs of an external run from the tape
like every other input (section 10.3). It normally runs AFAP and may run
under any mode (section 11 item 1; section 9 item 5). This mode is used for
batch research and backtests, and it is the mode benchmarked for N
(section 14).

### 4.2 Lockstep

Lockstep is AFAP with one or more controlled agents, typically RL agents
behind tessera-rl. A controlled agent is an in-process agent whose
decisions are supplied from outside:

- `run_until_decision() -> Decision`: the driver runs AFAP until an
  instant `t` at which a decision delivery is made to a controlled
  agent, finishes every event at `t`, then pauses and returns, for
  every controlled agent with a decision delivery at that `t`, as one
  batch, each such delivery with the observation as of that delivery.
  Decision deliveries are those of the agent's decision schedule (its
  timers and its subscriptions declared as decision triggers). Other
  deliveries (execution reports, account events) make no decision: the
  shim records them and returns them with the next decision delivery.
- `submit(actions)`: the actions become those agents' commands at that `t`,
  the same way an in-process agent's would (section 5.4): class 3
  arrivals at `t + max(think + L, 1 ns)`. Execution resumes. There is no
  ingress queue and no other thread (X-M5 D1 (a)). Actions are given
  per decision delivery. Each decision delivery reserves a block of
  insertion counters in place, at the shim's call, and that delivery's
  commands take its block, so they sort as the agent's own `on_event`
  calls would have put them.

The time between decisions is the agent's own choice: a timer it set, or
the events it subscribed to. A fixed step of Δ simulated ms is just a
recurring timer. Because the actions come from outside, the run is
reproducible only through its tape (section 11). Fitting tessera-rl's
fixed-size `State` and its action heads (tessera-rl.md section 7) is
ADR 0016. The full protocol (states, errors, how an episode ends, one
run per episode, the manifest fields) is `docs/design/lockstep.md`.

### 4.3 Paced real time

Paced mode has a speed factor `k`, a `Decimal` with at most 6 decimal
places in `[0.001, 1_000_000]`. It keeps a wall anchor `(w0, t0)`, first
taken when the run starts, and `wait_until(t)` sleeps until wall time
`w0 + (t - t0) / k`, or until an ingress item is pushed, in which case it
returns `Wait::IngressArrived` (section 2.3). The inverse,
`t_now = t0 + (w - w0) * k` rounded down, is the `t_now` of section 7.3.

Changing `k` is a class 0 control input, `SpeedChange { k }`, that only
the operator sends through ingress. After it is applied, the driver reads
the wall source once, `w_d`, and re-anchors at that reading with the old
map's value there: `(w0, t0) := (w_d, t_now_old(w_d))`. The map is
therefore continuous where it is evaluated, also under lag. Admission
order does not rest on that alone: session items take the previous
session admission time as a floor (section 7.3).
There is no pause (`k = 0`); the operator stops the run instead.

The pacing component reads an injected monotonic wall source, so tests
script it. It is the only wall clock reader in the driver. Edges also
read the wall clock (they carry no ban file); their readings, and the
pacing component's, go only to `diag/` and never enter a record (section
7.3).

When the core falls behind wall time (the simulation cannot keep up with
`k`), events are dispatched as soon as possible. The driver reports the lag
as a diagnostic, outside the tape, in `diag/` and as a status notice to
the gateway hub. It does not skip events and does not change their order.
Details: `docs/design/gateway.md` section 3.

## 5. In-process agent API (vision 4.4)

### 5.1 Shape

Sketch, not final code:

```rust
trait Agent {
    fn descriptor(&self) -> AgentDescriptor;           // kind, crate, version, determinism tier
    fn on_start(&mut self, cx: &mut AgentCx);          // subscribe, set timers, initial quotes
    fn on_event(&mut self, cx: &mut AgentCx, ev: &AgentEvent);
}

// AgentCx (borrowed per call):
//   now() -> SimTime
//   rng() -> &mut XRng                     // the agent's own stream, section 6
//   view() -> &MarketView                  // latency-delayed replica, section 5.3
//   account() -> &AccountView              // built from this agent's delayed execution reports
//   submit(Command) -> ClOrdId             // section 5.4
//   set_timer(at: SimTime, tag: u64)
//   subscribe(Subscription) / unsubscribe(..)
```

`AgentEvent` delivers:

- market data: book deltas, trades, top of book;
- reference prices, funding and lifecycle events;
- the agent's own execution reports (ack, reject, fill, cancel);
- timers.

Each is delivered at its class 4 instant.

Calls are synchronous, on the driver thread. An agent cannot block, spawn
tasks or read the wall clock. Async strategy code, such as market-maker-rs
connectors (market-maker-rs.md gap 5), is out of scope. Xynthex agents call
only the pure formula modules: A-S, GLFT, grid and so on (market-maker-rs.md
section 6).

### 5.2 Commands

| Command | Meaning |
|---|---|
| `New { instrument, side, price_ticks, qty_lots, tif, kind, cl_ord_id }` | `kind`: `Limit`, `PostOnly`, `Iceberg { display }` (as built, ADR 0031: a flag of a `Limit` that rests), `Market { collar_ticks }`; `tif`: `Gtc`, `Ioc`, `Fok`, `Gtd(SimTime)` |
| `Cancel { order }` | |
| `Replace { order, price_ticks, qty_lots }` | `qty_lots` is the new open quantity; execution in section 8.3.2 |
| `MassCancel { scope }` | own orders only, by instrument, expiry or all. As built (issue #22): `MassCancel { owner, account, instrument, side, triggers }`, each filter optional; with `triggers` the sender's open triggers on the same filters go too; answered by one `MassCancelled { orders, triggers }` after the cancels (`CancelReason::MassCancel`), or `MassCancelRejected` (`NotOwner`, `SessionNotOpen`). No expiry filter yet |

**Hedge mode** (ADR 0028). `VenueInput::PositionMode { account, hedge }`
sets an external account's mode, answered by `PositionModeChanged` or
`PositionModeRejected` (`UnknownAccount`, `OpenPosition`, `LiveOrder`,
`OpenTrigger`; an order or a trigger on spot does not hold the mode). It
is a class 3 input, in the order of the session's commands. A `New` or a
trigger on a derivative then names its leg; one that names none, or names one on a one way account or on spot, is
rejected with `PositionSide`. A close of a leg follows the reduce only
rules against that leg.

`order` refers to an order by `OrderId` or by `ClOrdId`. External sessions
use the same command set (M4).

Who may act on an order. An owner acts on its own orders. One exception
(X-M4, `docs/design/gateway.md` 5.4): a session may `Cancel` by `OrderId`
any resting order of its own account, so an order left by a closed
session of that account is never orphaned. Cancel by `ClOrdId`, `Replace`
and `MassCancel` stay own-orders-only. Another account's order is a
rejection. Liquidation orders are IOC (ADR 0014) and never rest, so the
exception cannot reach them.

Invariant: the core never submits stop, trailing-stop or pegged orders
(the orderbook-rs `special_orders` types, which OCOB enables at its
`Cargo.toml:73`). The command set above has no such kind, so no stop can be
elected, and every book call produces at most one `TradeResult`. A call
observed to produce more than one is a `Fatal` output (section 8.3.1).

### 5.3 Market view and latency

Latency comes from configuration (vision 4.7). It has three parts:

- an inbound latency (agent to exchange) and an outbound latency
  (execution reports). Both are per agent, either fixed or drawn on
  exchange-owned streams keyed by agent (`LAT_IN`, `LAT_OUT`, section 6.2),
  so latency draws never consume the agent's strategy stream;
- a market data latency, which belongs to a **feed**. A feed is declared
  in the manifest with three settings:
  - its latency, either fixed or drawn on the feed's own stream (`LAT_MD`,
    owner = feed id);
  - its conflation rule (for example top of book every 100 ms, or every
    delta);
  - the instruments it carries.

  Each agent reads exactly one feed.

The driver keeps one replica of the books **per feed**, not per agent.
Every agent on a feed receives the identical delivery sequence: the same
deltas, at the same instants, in the same order, because one schedule
computed from the feed's stream serves them all. A shared replica is
therefore exactly what each of those agents would have built for itself.
This bounds memory and update cost for 650 books.

Two agents share a replica only when they share a feed. If an agent has a
per-agent stochastic market data latency, it gets its own feed, and so its
own replica. Config validation rejects a feed whose agents declare
different conflation or latency settings. `view()` returns the agent's feed
replica, restricted to its subscriptions.

A run can give an agent a zero-latency `DirectView` of core state instead.
This is a declared, per-agent manifest option meant for oracle baselines;
the manifest records it.

### 5.4 From decision to core input

When an agent calls `submit` at time `t`, the driver:

1. assigns the agent's next `ClOrdId` if the agent did not supply one;
   `ClOrdId`s must be unique per agent;
2. draws the inbound latency `L` and pushes a class 3 arrival at
   `t + max(think + L, 1 ns)`, where `think` is the agent's declared
   decision latency (default 0). The 1 ns floor keeps the same-instant
   order from running backwards (section 2.2, rule 7): an agent woken in
   class 4 at `t` cannot place an arrival into an instant already being
   dispatched. Config validation reports a latency model whose minimum is
   below 1 ns; the floor applies anyway;
3. returns at once. The command reaches the core only when the arrival is
   dispatched. Until then the agent has no ack.

Commands submitted in one `on_event` call keep their submission order,
because `ins` increases with each push. With equal latencies they arrive
in that order.

### 5.5 Market data delivery

When the core emits outputs for input `seq`, the driver schedules:

- each recipient's execution reports at `t + outbound latency`;
- market data deltas once per feed, at `t + feed latency` (one draw per
  output batch from the feed's stream when the latency is stochastic),
  conflated by the feed's rule. The same events update the feed replica
  and reach every agent on the feed;
- for each declared external feed, one release to the gateway hub at
  `t + feed latency`, by the same rule (`docs/design/gateway.md` 6.2).

All of these are class 4 events, pushed in output order.

### 5.6 Determinism tiers

Every agent declares a tier in its descriptor. The fundamental process
declares one too.

| Tier | Requirement | Consequence |
|---|---|---|
| `CrossPlatform` | follows core rules 4 and 5 (integer, `libm` only, Xynthex RNG); its golden test passes on x86_64 Linux and aarch64 macOS | re-simulation exact on any reference platform |
| `SamePlatform` | deterministic, but uses `std` transcendental `f64` or a library not yet golden-tested on both targets (OSL pricing today, OSL.md section 7) | re-simulation exact on the same target triple and build |
| `External` | RL inference on non-deterministic hardware, humans, gateway clients, lockstep controllers | reproducible only through the tape |

The run's tier is the weakest tier among its agents and its fundamental,
and `External` whenever the run has an ingress queue (`serve`; gateway.md
3.5) or a controlled agent (section 4.2), whose descriptor declares
`External`. It is recorded in the manifest (section 10.2). The M2 exit
criterion (identical hashes on x86_64 Linux and aarch64 macOS) needs a
`CrossPlatform` run.

## 6. Randomness: one seeded stream per agent (vision 4.1)

### 6.1 Generator and derivation

- **Run seed:** `u64`, declared in the manifest.
- **Stream key:** `(domain: u16, owner: u32, index: u32)`.
- **Stream seed:** the stream key is folded into the run seed with FNV-1a
  and mixed with SplitMix64, as in fauxchange's `SplitMix64::keyed`. This
  is a copy candidate: fauxchange `ab0eb51` `src/rng.rs`, MIT, crate
  private, so copied and not depended on (ADR 0001).
- **Generator:** xoshiro256++, seeded from four SplitMix64 outputs of the
  stream seed, which is the authors' reference seeding. Its state is 32
  bytes, so it is trivial to snapshot. Known-answer tests use the reference
  C output.
- **Implementation:** the generator and the distributions live in
  `xynthex-kernels::rng`, so they inherit its bans: every `std`
  transcendental is forbidden and `libm` is the only route. The driver
  keeps the registry of streams per agent and feed. Neither `rand` nor
  `rand_distr` is in the path, so stream values do not depend on
  their versions. Those versions are a known reproducibility caveat in
  OptionChain-Simulator (OptionChain-Simulator.md section 6).
- **Distributions,** also Xynthex-owned and built only on `libm`:
  - uniform in [0, 1) from 53 bits, and the open interval (0, 1) as
    `(k + 1/2) / 2^52` from 52 bits, exact and never 0 or 1;
  - exponential by inversion, with the rate entering as a `Decimal` in
    `(0, 10^9]` (at most 9 decimals) and converted to the nearest `f64`
    (section 8.5), so every draw is finite;
  - normal by Box-Muller: the open uniform for the radius, then the
    `[0, 1)` uniform for the angle, the `sin` sample discarded;
  - Poisson arrivals as exponential gaps.

  fauxchange's `standard_normal` is the model here, with `ln` taken from
  `libm` instead of `std`.

### 6.2 Domains

| Domain | Owner | Used by |
|---|---|---|
| `AGENT` | agent id | the agent's own strategy (`cx.rng()`) |
| `LAT_IN`, `LAT_OUT` | agent id | inbound and outbound latency (section 5.3) |
| `LAT_MD` | feed id | market data latency of a feed (section 5.3) |
| `INFO` | agent id | information noise for informed traders (ADR 0006 information model) |
| `FUNDAMENTAL` | process id | fundamental process (section 8.4) |
| `SCENARIO` | 0 | scenario generation, such as initial books and strike grids, when randomised |
| `0x0100` (`EPISODE`, `xynthex-rl`) | 0 | the run seed of training episode `k`, index `k`, from the training seed (ADR 0016 section 3) |
| `0x0101` (`EXPLORE`, `xynthex-rl`) | 0 | the learner's exploration in training episode `k`, index `k`, from the training seed (ADR 0016 section 14) |
| `0x0102` (`EVAL`, `xynthex-rl`) | evaluation role tag | a policy's sampling in an evaluation episode, index 0, from its seed (ADR 0016 section 14) |

Stream keys depend only on declared ids, never on creation order. Adding
agent `k` does not change the draws of agent `j`; a property test checks
this (section 9).

An agent that needs `rand` traits gets an adapter implementing
`rand_core::RngCore` over its stream. Any `rand_distr` sampling it does is
then bound to that crate's version, which the manifest records. The agent
declares `SamePlatform` unless that sampling is golden-tested.

## 7. Ids and external input

### 7.1 Ids

| Id | Type | Assigned by | Rule |
|---|---|---|---|
| `RunId` | UUID | manifest | UUIDv5(Xynthex root namespace, scenario hash, run seed). A re-simulation of the same scenario and seed is the same run. |
| `ExecutionId` | UUID | driver | random, diagnostic only, never hashed. Tells two executions of one run apart in the registry. Written to the first line of `diag/driver.jsonl` and `diag/gateway.jsonl`; the registry keeps it in an index outside every hash and cites entries by entry id, never by `RunId` or `ExecutionId` (`docs/design/registry.md` 2, 3.4) |
| `Seq` | `u64` | driver | core input sequence, from 1, contiguous |
| `AgentId`, `AccountId` | `u32` | scenario config | declared, stable |
| `SessionId` | `u32` | core | at an accepted class 0 `SessionOpen` input, next value from 1 in seq order; a rejected open assigns none |
| `InstrumentId` | `u32` | core | dense, at listing (sub-step 2.7), in listing order (DES-ECON 3.1; section 2.2, rule 9), never reused after an expiry. Order of per-instant loops: section 2.2, rule 5 |
| `OrderId` | `u64` | core | global counter from 1, at acceptance; passed to the book as `pricelevel::Id::Sequential(order_id)` (pricelevel 0.10.2 `src/utils/id.rs:17-29`) |
| `ClOrdId` | `u64` | agent or session | unique per agent or session; a duplicate is rejected |
| `TradeId` | `u64` | core | global counter, one per maker and taker match |
| `ExecId` | `(Seq, u32)` | core | input seq and output index |

Engine-internal ids:

- **What they are:** the books mint their own ids. orderbook-rs and OCOB
  trade UUIDs are UUIDv5 over a namespace plus a counter. Book
  `engine_seq` values are per book. OCOB also mints a per-node
  `Uuid::new_v4` (OCOB `book.rs:529`).
- **Handling:** they never enter an output record or a hash. The router
  keeps any mapping it needs in diagnostic state.
- **Namespace:** Xynthex still sets a deterministic trade namespace,
  UUIDv5(`RunId`, symbol). For linear books this goes through
  `with_clock_and_namespace`. For option leaves it goes through the root
  namespace, from which OCOB derives UUIDv5(root, symbol) per leaf (OCOB
  `book.rs:433-445`).
- **Why:** the default namespace mixes wall clock and pid (OrderBook-rs
  `book.rs:113-136`). With the run-derived namespace, engine ids are
  stable too, which helps debugging. The hashes are still unaffected if
  upstream changes how it mints ids.

### 7.2 What counts as an input

Every core input is recorded:

- agent arrivals;
- external commands;
- fundamental updates (class 1);
- the class 2 system sub-steps and the GTD evictions the driver schedules
  from configuration;
- control inputs (class 0).

Recording the scheduled events too keeps replay trivial: replay feeds the
tape in order and never re-derives a schedule. To catch a tampered or
truncated tape, the core checks the scheduled inputs against the schedule
it derives from the manifest config. A missing or extra funding instant,
for example, is a `ScheduleMismatch` replay error (section 10.3).

The lifecycle instants are part of that schedule. Settlement instants
(2.6) and roll instants (2.7) follow from the calendar and the initial
grid (DES-ECON 3.6 to 3.8), which depend on the config alone. A 2.7
input carries no instrument spec: which strikes a roll or a refresh lists
depends on the index published in the run, so the core derives them and
records them in the listing output (section 2.2, rule 9).

A 2.9 input is recorded like every other input, and it is the exception
to that check: it is scheduled from the `LiquidationDue` output of
sub-step 2.8 (section 2.2), so it is not in the schedule derived from
the configuration. Its check is against that output: a 2.9 input
appears at `t` if and only if the 2.8 input of the same `t` emitted
`LiquidationDue`. A 2.9 input without it, or a `LiquidationDue` with no
2.9 input after it, is a typed replay error (section 10.3; XM3-11).

### 7.3 Ingress (paced)

Gateway sessions and the frontend push commands into one bounded
multi-producer queue. Lockstep controllers do not: their actions enter
through section 5.4 (section 4.2; X-M5 D1 (a)). On each loop iteration,
before it dispatches the next event, the driver drains the queue in queue
order. Each item becomes a core input admitted at `t_adm`, where `t_last`
is the time of the last dispatched event of any class, the queue watermark
(section 2.2, rule 7), and `t_now` is the paced mapping of wall time to
simulated time (section 4.3):

- a session item (`SessionOpen`, an order command, `SessionClose`):
  `t_adm = max((t_now > t_head ? t_head - 1 ns : t_now), t_last + 1 ns, t_prev)`, where
  `t_head` is the time of the event queue's next event (under lag the item
  is admitted just before it, not behind the backlog; gateway.md 4.2,
  XM8-BE1) and `t_prev` is the previous session item's `t_adm`, so session
  admissions never decrease in queue order;
- an operator item (stop, speed change): `t_adm = t_last + 1 ns`, ahead of
  any backlog, so a lagging run stops or changes speed at once.

Its class follows its kind (XM4-01; `docs/design/gateway.md` section 4):

- class 0 at `t_adm`: `SessionOpen`, and the operator's speed change and
  stop;
- class 3 at `t_adm` plus the inbound latency declared for the session's
  account (fixed, so one session's items keep their push order): order
  commands and `SessionClose`.

The item has no time field. A drain pops at most the items present when
it starts. When the queue is full the edge rejects the item to its client
and nothing is taped; closes and run control have reserved slots and are
retried, never dropped (gateway.md 8.1).

Which item arrives first is decided by queue arrival, a race between
threads. That is the point at which external non-determinism enters. Once
dispatched, the item is ordered and recorded, so the tape reproduces it
exactly. An admitted item that is never dispatched (the run ended first)
is never taped (gateway.md 4.3).

Transport timestamps are never in a record. FIX `SendingTime`, SBE header
times, socket receive times and the wall time of admission all go to a
diagnostic side file that is not hashed (section 10.1). An external record
carries only the `SessionId`, the client fields and the admitted `t`. The
client fields are, for `SessionOpen`, the account and the
cancel-on-disconnect flag; for a command, the existing order command with
owner `Session` and its account; for `SessionClose`, the close reason
(gateway.md 5.3). Credentials, CompIDs, addresses and protocol details
are not client fields.

When a session closes (logout, disconnect or heartbeat timeout), the edge
sends a `SessionClose` input, admitted like any other ingress item. It is
class 3, not class 0, because it can change books (section 2.2, rule 2).
If the session asked for cancel-on-disconnect, the core cancels its orders
as part of that input.
Xynthex implements this itself, because IronFix FIXP does not provide it
(IronFix.md; `on_closed` is a no-op).

## 8. Multi-book routing

### 8.1 Router

The router is a dense `Vec<BookSlot>` indexed by `InstrumentId`. A slot
holds the instrument status, the instrument specs (from DES-ECON) and a
backend handle:

- `Linear(orderbook_rs::OrderBook<()>)` for spot, each dated future and the
  perp. These are plain books (OrderBook-rs.md, Gaps: no instrument
  semantics). All contract semantics live in DES-ECON components.
- `OptionLeaf(Arc<OptionOrderBook>)` for each option series, created
  through OCOB's hierarchy: one `UnderlyingOrderBookManager`, one
  `UnderlyingOrderBook`, an expiration per listed expiry, and strikes. The
  slot caches the leaf `Arc` so routing never goes through the symbol
  index.

Under rolls (section 2.2, rule 9; DES-ECON 3.7, 3.10):

- **Expiration key.** The `ExpirationDate::DateTime` passed to
  `get_or_create_expiration` is the nominal instant of DES-ECON 3.7: the
  calendar date of the expiry at its offset within the day, in UTC. On the
  real calendar it is the expiry instant itself. On a compressed calendar
  it gives each expiry its own key and symbol date.
- **Strikes.** Each strike enters through `get_or_create_strike`, from
  the Xynthex generator (DES-ECON 3.9). OCOB's `StrikeGenerator` and its
  strike range configs are not used (section 10.2).
- **Release.** When an instrument reaches `Expired`, its slot keeps the
  id, the spec and the status, and drops the backend handle. For an
  option expiry the cached leaf `Arc`s are dropped and the expiration is
  removed from the hierarchy. The `Vec` never shrinks and an id is never
  reused, so indexing by `InstrumentId` stays valid for late orders,
  which the slot status rejects.

The book type parameter is `()` everywhere, matching OCOB's leaf type
`DefaultOrderBook = OrderBook<()>` (OCOB `book.rs:320`). Order metadata
(account, agent, `ClOrdId`, submit time) lives in the core's order table,
keyed by `OrderId`.

### 8.2 What Xynthex uses upstream, and what it does not

**Uses:**

| Upstream | Purpose |
|---|---|
| orderbook-rs `OrderBook` | matching, TIF, STP, fees per book, tick and lot, `total_quantity_at_price` (`book.rs:4221`); on linear books, submits only through `add_order_with_committed` (`modifications.rs:2531`), section 8.3.1; market orders are collared IOC limits on that same entry point (section 8.3), so the native market order entry points are not used |
| OCOB `OptionOrderBook` `_full` add methods (`book.rs:1331-1546`) | option leaves; these return the `TradeResult` on success. `replace_order_full` is not used (section 8.3.2) |
| OCOB trade capture: `arm_trade_capture`, `clear_trade_capture`, `take_trade_result` (`book.rs:820,856,841`) | option leaves: recovers the trades of a call that failed after fills (section 8.3.1) |
| OCOB `cancel_order`, `set_status` | cancel on option leaves; `set_status` stays for the expiry lifecycle (XM2-13) |
| OCOB hierarchy setters | set once, before the first node: clock, trade namespace (the run), state tracking off, STP; no fee schedule (fees are the ledger's) |
| orderbook-rs `OrderBook::with_clock_and_namespace` | the only book constructor the core and OCOB's configured leaves use; from 0.15.2 it derives no default namespace (UP-13) |

The exact list of OCOB items the core calls is in the router's module
docs (`crates/xynthex-core/src/router.rs`). `clippy.toml` bans the rest of
the known wall clock surface (section 10.2).

**Does not use:**

- **Upstream sequencers and journals:** OCOB `SequencedUnderlyingOrderBook`
  and orderbook-rs `Journal` / `ReplayEngine` as the system of record.
  Xynthex needs one sequence across all books, and those are per underlying
  or per book with no book id (OrderBook-rs.md, Event recording; OCOB.md,
  Sequencer). A second journal would duplicate the tape. The orderbook-rs
  `ReplayEngine` stays useful as a differential test: it replays a per-book
  command stream extracted from the Xynthex tape and compares the snapshot
  (section 9).
- **`BookManagerStd` and `BookManagerTokio`:** their cross-book helpers
  iterate a `HashMap` (OrderBook-rs `manager.rs:578-656`), and they stamp
  `TradeEvent` with wall time (`manager.rs:197`).
- **Mass-cancel helpers:** neither upstream's nor OCOB's. Xynthex cancels
  from its own order table, in `OrderId` order, one cancel per order, so
  the output order is the same for every backend.
- **OCOB `inner()` for writes:** it bypasses status checks (OCOB.md,
  Market and special orders). Read-only `inner()` access for level queries
  is allowed.
- **Wall-clock components:** OCOB `GreeksEngine` timestamps,
  `calculate_tte_years`, `MockPriceFeed` and `StaticPriceFeed`, the
  `ExpirationDate::Days` keys, and OCOB's `ExpiryLifecycleManager` run on
  its own. Section 12 lists each one.

### 8.3 Order handling

Admission happens in the core before the book is called:

1. the instrument status must be `Active`;
2. per-agent rate limits, counted in simulated time;
3. the pre-trade check of the DES-ECON collateral contract (DES-ECON
   11.2: the rule `margin.rule` names);
4. a unique `ClOrdId`;
5. the order is on the tick and lot grid and within the price band.

The core then calls the backend.

**Privileged liquidation orders (ADR 0014).** The orders that sub-step
2.9 generates, the spot sale and the plan orders of section 8.3.4, do
not go through that admission:

- they skip the rate limits (step 2), the pre-trade check (step 3) and
  the price band of step 5;
- they carry no `ClOrdId` and no latency;
- they are IOC limits of the account in liquidation, with origin
  `Liquidation`;
- they stay on the tick and lot grid, and step 1 holds: the core offers
  the plan only `Active` instruments;
- no such order trades beyond `liq.max_slippage` from the mark (section
  8.3.4), which takes the place of the price band.

Makers fill and are reported exactly as for a class 3 taker (outputs 1
to 6 below).

`Market` orders, on every book (XM2-06a):

- The core turns a market order into an IOC limit. The limit is the best
  opposite price plus `collar_ticks` for a buy, or minus it for a sell,
  read from the book when the input is applied. A buy limit that does not
  fit in ticks is a reject, a sell limit is at least 1 tick, and a book
  with no opposite price rejects the order. The order then follows the IOC
  path: fills up to the limit, the remainder cancelled.
- **Why on linear books too:** the behaviour is the same on both backends;
  a collar never trades through its limit; and orderbook-rs has no market
  order entry point that is both STP aware and on the committed path
  (`submit_market_order_with_user` has no `_with_committed` variant).
- **Option leaves:** OCOB does not wrap market orders (OCOB.md, Market and
  special orders), so the same rule applies there.
- **Price band (ADR 0027).** The collar is measured from the best opposite
  price, so it gives no protection once a sweep has emptied the makers'
  levels: the best price is then whatever rests far behind. On a linear
  book (spot, future, perpetual) with a published mark, the venue's gate
  gives the order flow the band `[mark * 0.95, mark * 1.05]` on the tick
  grid (`exchange::PRICE_BAND`, rounded inwards). A buy above its high or
  a sell below its low is beyond it: a resting (GTC) order or a replace
  there is rejected `PriceBand`; a market order, an IOC or a FOK is
  clipped to the band, trades only inside it, and its remainder is
  cancelled `PriceBand` (rejected `PriceBand` when nothing inside the band
  can trade). Liquidation orders and trigger children go through the same
  check. An option's band is 5 % of the index on either side of its mark,
  or 10 % of the mark if that is more (QA N32), with the same rule; liquidation orders on options are exempt,
  and the leaves keep their own band besides.
- **Loss limit (QA N32, ECON 11.2).** Under `xynthex-m2/4` and the
  scenario rule, a risk-reducing market order, IOC or FOK whose loss
  against the mark the account cannot pay is clipped to the worst price it
  can (`Admission::loss_limit`); a GTC order or a replace is rejected
  `InsufficientCollateral`.

Outputs of one order input, in this order:

1. accept or reject;
2. fills, in `TradeResult` match order, each with maker and taker legs;
3. trades;
4. the terminal state of the order, if it does not rest: filled, or
   cancelled with a reason (IOC remainder, STP taker cancel, engine abort);
   a resting order that sub-step 2.9 removes ends cancelled with reason
   `Liquidation` or `AutoDeleverage` (section 8.3.4);
5. ledger postings, from DES-ECON;
6. L2 deltas: every price the input touched, with its instrument, bids
   first and then asks, each side by ascending price, with the quantity
   resting there after the input (0 for a level that emptied).

Each fill leg, maker and taker, is its own output with its own `ExecId`.
Every order that leaves the order table gets a terminal output, a maker
that filled out included. A `ClOrdId` stays used for the whole run, so a
duplicate is rejected even after the first order ended. It is used from
the duplicate check on: an order rejected for any later reason (inactive
instrument, quantity, admission, the book) still consumes its `ClOrdId`. An instrument that
is halted rejects new orders and still accepts cancels.

#### 8.3.1 Errors after fills

A submit can execute trades and then fail. The upstream cases are:
- an unfillable IOC or market remainder;
- an STP taker cancel after earlier non-self fills;
- an aborted sweep (`MatchAborted`);
- a residual that cannot be admitted.

The plain API returns only the error (OrderBook-rs `trade.rs:275-296`). On
option leaves, the OCOB `_full` methods return `Err` while the executed
fills reach only the leaf's trade listener (OCOB `book.rs:1325-1330`,
`:1372`). Those trades are committed: the book has changed. Turning the
input into a reject would lose fills that happened, and the ledger and L2
would no longer reconcile with the book.

Rule: **the core records exactly the trades the book committed, once,
whatever the call returns.**

- **Linear books.**
  - The router submits only through the `*_with_committed` entry points.
    On failure they return a `SubmitFailure` carrying `committed`: the very
    `TradeResult` the listener received for that call.
  - The core emits the accept, then the committed fills and trades, then
    the order's terminal state with the error mapped to a cancel reason.
  - A failure with `committed = None` is a plain reject.
  - Xynthex builds these books, so it installs its own trade listener,
    which counts the `TradeResult`s of each call and keeps the
    `engine_seq` of the last one. On every call, not only in debug builds,
    the listener must have seen exactly the result the call returned
    (none, or one with the same `engine_seq`); anything else is `Fatal`
    (section 5.2 invariant).
- **Option leaves.** OCOB has no `*_with_committed` variant (UP-10), so the
  router uses the leaf's single-slot trade capture. It is exact here,
  because the core is the only writer of every book (section 2.4, rule 2).
  - At listing, the router arms capture on every leaf
    (`arm_trade_capture(true)`).
  - Before every leaf call (add, cancel, size-down), it clears the slot
    (`clear_trade_capture`).
  - After the call, it takes the slot (`take_trade_result`).
    - `Ok` with a returned `TradeResult`: the returned value is used; the
      captured one must have the same `engine_seq` and taker, checked on
      every call, not only in debug builds; otherwise `Fatal`.
    - `Ok` with an empty `TradeResult` (the order rests without
      matching): the slot must be empty; otherwise `Fatal`.
    - `Ok` with a returned `TradeResult` whose `engine_seq` differs from
      the captured one: the call produced more than one `TradeResult`
      (the slot keeps the last), so it is `Fatal` (section 5.2 invariant).
    - `Err` with a captured trade whose taker order id is the submitted
      order: the error-after-fills path. Same outputs as for linear books.
    - `Err` with nothing captured: a plain reject.
    - A captured trade whose taker order id is not the submitted order is
      impossible under a single writer. It is a `Fatal` output.
  - Arming makes every match on a leaf clone its `TradeResult` under a
    lock. B1 measures that cost (section 14), and UP-10 removes it.
- **Book reconciliation.** After every call, before any terminal output,
  each maker of the call's trades must rest with its table quantity (or be
  gone if it filled out), and the incoming order must rest with its open
  quantity (or be gone if it ended). This also catches a second
  `TradeResult` that the leaf's single slot would have overwritten.
- **Dedup.** A call's trades enter the outputs once, whether they came from
  the return value, `committed` or the capture slot. Each engine
  `TradeResult` (identified by its `engine_seq`, kept in diagnostics) is
  consumed once, and each of its trades maps to exactly one Xynthex
  `TradeId`.
- **FOK** checks fillability before any mutation (OrderBook-rs
  `fok_fillable_quantity`, `matching.rs:2494`), so a FOK that is not
  fillable is a plain reject. If a FOK fails after fills anyway (an
  aborted sweep), the general rule above applies.

#### 8.3.2 Replace

The same rule applies on both backends. Here "current" is the order's open
quantity in the core order table.

| Case | Execution | Queue priority |
|---|---|---|
| same price, `qty_lots` equal to current | no book call; the replace is acknowledged as a no-op | kept |
| same price, `qty_lots` below current | native `OrderUpdate::UpdateQuantity` (OrderBook-rs `update_order`, `modifications.rs:778`; contract #203, `modifications.rs:589-592`). It cannot trade, so it has no error-after-fills path | **kept** |
| price change, or size up | `cancel`, then a new add with the **same** `OrderId` on the committed path (section 8.3.1). The add can cross, and its fills and STP effects are handled as for any add | lost: the order goes to the back of the new level |

- **Linear books:** the add is `add_order_with_committed`.
- **Option leaves:** the add is the `_with_tif_and_user_full` method under
  armed capture.
  - OCOB `replace_order_full` (`book.rs:1784`) is not used. It always goes
    through `OrderUpdate::Replace`, which loses priority even on a
    size-down, and its fills come only from a separate capture slot.
  - OCOB has no wrapper for `UpdateQuantity`. A same-price size-down on a
    leaf is therefore the one allowed write through `inner()`:
    `inner().update_order(UpdateQuantity)`.
  - It is allowed because the core has already checked the instrument
    status and price band, and a size-down cannot match.
  - UP-12 asks OCOB for a wrapper, which removes this exception.

Reusing the `OrderId` after its cancel is accepted: the engine rejects
only an id that is resting or pending as a stop (`DuplicateOrderId`,
OrderBook-rs `modifications.rs:2682`). A test pins this on both backends
(section 9, item 11). There is no fresh-id fallback: the core issues every
id and reuses one only after the book dropped it, so a `DuplicateOrderId`
from the engine, on any add, is `Fatal` (`FatalReason::DuplicateOrderId`).

More rules:
- `qty_lots` is the new open quantity. A replace to 0 is rejected; cancel
  the order instead. The order keeps its identity and earlier fills, and
  the table's `qty` stays filled plus open.
- Admission sees the new shape first (`Admission::resize`). Its hold is
  committed when the order takes that shape, and rolled back otherwise.
- If the re-added order is refused before any fill, the old order is
  already cancelled: the replace is rejected (`ReplaceRejected` with the
  book's reason), and the order ends `Cancelled(ReplaceRejected)` and is
  released once.

The L2 touched set of a replace is the previous price and the new one
(section 8.3).

#### 8.3.3 STP maker cancels

The STP mode of each instrument comes from its listing (the manifest);
there is no default in code. On option leaves the mode is fixed per
underlying: OCOB's setters reach only nodes built after them, so the
router refuses an option listing that asks another mode than the
underlying's first one.

Self-trade prevention needs a user id on every order:

- The STP identity is the account. Every order carries
  `user_id = Hash32` derived from its `AccountId`, a fixed encoding that is
  never zero, because `Hash32::zero()` bypasses STP (OrderBook-rs
  `stp.rs:22-25`).
- Linear books receive it in the `OrderType`. Option leaves receive it
  through the `_with_tif_and_user_full` methods (OCOB `book.rs:1432`).

Under `CancelMaker` and `CancelBoth`, the engine cancels resting **maker**
orders of the taker's own account during the sweep:

- `CancelMaker` cancels every same-user order at each level the sweep
  touches;
- `CancelBoth` cancels one maker, together with the taker.

These cancels go through `cancel_resting_maker_on_level` (OrderBook-rs
`matching.rs:1381-1424`, `modifications.rs:1514`). That call emits a
level-change event and records `Cancelled { SelfTradePrevention }` in an
attached tracker. The maker ids are **not** in the `TradeResult`, its
`MatchResult` or `SubmitFailure`. The core therefore finds them by
reconciling state, with no upstream API needed:

1. **Candidates before the call.** From its own order table, the core
   takes the taker account's resting orders on the opposite side of the
   same instrument whose price the taker can reach: at or better than the
   taker's limit, and every order for a market or collar order. The set is
   ordered by `OrderId`. With STP off, or with no candidates (the usual
   case for a market maker, whose quotes never cross each other), this step
   costs nothing. STP off is for a book without a ledger: `LedgeredExchange`
   refuses it at construction and at listing, because the ledger refuses a
   self-trade.
2. **After the call,** on every call, also when the book refused the
   taker before any fill (a `CancelBoth` with only own makers), the core
   reads `get_order(id)` for each candidate in that order (OrderBook-rs
   `book.rs:4348`; read-only `inner()` on leaves).
   - A candidate that is gone was STP cancelled; self-match cannot fill
     it.
   - A candidate that rests with its table quantity was untouched.
   - Any other quantity is `Fatal`.
3. **Outputs per STP-cancelled maker,** in `OrderId` order, after the
   taker's fills:
   - `Cancelled { reason: SelfTradePrevention }` to its owner;
   - the order table entry made terminal;
   - its collateral reservation released (DES-ECON 11);
   - its price added to the L2 touched set (section 8.3).

   The taker's own outcome follows the general rules: rest, fill, or a
   terminal cancel for `CancelTaker` and `CancelBoth` (section 8.3.1).

A candidate whose book state cannot be explained this way (for example
more quantity than the table holds) is a `Fatal` output. The same
reconciliation runs for a crossing replace:
a replace that changes price or sizes up is a cancel and an add on both
backends (section 8.3.2), so it is reconciled like any add. The engine's
modify-path STP check (`check_modify_stp_self_cross`, OrderBook-rs
`modifications.rs:1955`) is never reached, because the only modify the
core uses is a size-down, which cannot cross.

UP-11 asks OrderBook-rs to report STP-cancelled maker ids in the
`TradeResult` and `SubmitFailure`. With it, step 2 becomes a debug check.

The router builds L2 deltas from the set of touched price levels. It
collects, per book and side:

| Operation | Touched levels |
|---|---|
| new order | its price, if any quantity rests, and every level consumed in the match |
| replace | the order's **previous** price and its new price (the same level for a size-down), plus every level consumed if the new price crosses |
| cancel | the cancelled order's price |
| `MassCancel`, `SessionClose` (cancel on disconnect), GTD eviction, expiry halt (2.6), liquidation and auto-deleveraging cancels (2.9) | the price of every order removed |
| liquidation order (2.9) | every level consumed in the match; an IOC never rests |
| STP | the price of every maker found STP cancelled (section 8.3.3), and the taker's price if it rests |
| iceberg refill | the level of the refilled order |

After the call, the router reads `visible_quantity_at_price` for each touched
level (what an iceberg order hides is in no level, ADR 0031) and emits the new aggregate per level, 0 meaning the level is gone.
Deltas come out in ascending price per side, bids first. The set is
computed from what the core knows:
- the command;
- the `TradeResult` (consumed levels and maker order ids);
- the core order table (the prices of cancelled and replaced orders).

Every book change therefore emits a delta, including requotes; the
Backend's missing deltas on market-maker requotes are the failure this
avoids (Option-Chain-OrderBook-Backend.md). The router does not rely on a
price-level listener, because OCOB installs one only under the `nats`
feature (OCOB `book.rs:497`; see UP-6). A debug-build check compares each
book's L2 after every input with the replica built from the deltas.

There are no atomic operations across books in v1. Each input touches at
most one book, except `MassCancel`, `SessionClose` and sub-steps 2.6 and
2.9. The core expands those into ordered per-book steps inside the same
input, in `InstrumentId` order and then `OrderId` order. Sub-step 2.9
has its own order (section 8.3.4): the phase 1 cancels by `AccountId`,
`InstrumentId`, then `OrderId`; then, per account in `AccountId` order,
the spot order, the plan orders in the plan's execution order, and the
auto-deleveraging closes by `InstrumentId`.

#### 8.3.4 Liquidation (sub-step 2.9)

ADR 0014 decides this sub-step. The economic rules (the margin rule, the
shortfall, the insurance fund, the auto-deleveraging price and the
journal) are DES-ECON 10 and 11; this section fixes the order of work
and the outputs.

**Trigger.** It reads only the collateral view of sub-step 2.8 at `t`.
An account is **due** when that view has `state != Healthy` and the
account has work: an open futures, perp or option position, at least
one spot lot of XYZ, a resting order, or `debt > 0` while `INSURANCE`
is positive. `collateral == mm` is healthy and does not trigger. An
account that is first due gets the flag `in_liquidation`, carried in
its view until the liquidation ends (DES-ECON 11.1). An account in
liquidation that the view finds `Healthy` leaves it with
`LiquidationEnded` (`Recovered`), before the due list. The state
recomputed after a mandatory debit never triggers by itself: the next
2.8 view does.

**Phase 1: cancels.** The resting orders of every due account are
cancelled, by `AccountId`, `InstrumentId`, then `OrderId`, with cancel
reason `Liquidation`. Every phase 1 cancel precedes every order of
the input, so no due account can be a maker of another's liquidation
orders.

One exception (QA N33): under a rule that cancels a stressed account's
orders at its views (`xynthex-m2/3` and later), an account whose pass
can close nothing keeps its resting orders, which that rule has left
risk reducing only, and its reduce only triggers. A pass can close
nothing when no `Active` position has an opposite level within its
slippage cap, no spot bid reaches the limit of a spot sale, and the
residual would neither draw on the fund nor run auto-deleveraging.

**Phase 2: one pass per due account `L`,** in `AccountId` order:

1. **Reassess.** The view of `L` is recomputed from the ledger at that
   moment, with the marks of `t`: earlier passes may have changed it.
   If it is `Healthy`, the outcome is `Recovered` and the pass ends.
2. **Spot sale.** The core generates this order itself; it is not part
   of the margin-rs plan. If `L` holds XYZ and the spot book is
   `Active`, the core sends one IOC sell with limit
   `I_t * (1 - liq.max_slippage)` rounded up to a tick. Its size is the
   fewest lots whose proceeds on the visible bids, net of the maximum
   taker fee (DES-ECON 10.4), reach `max(mm - collateral, -cash_usdc)`,
   or the whole holding in whole lots, at most what those bids show or
   `max_qty`, whichever is more. A spot sale or a plan order over the
   instrument's `max_qty` goes in several IOC orders. Unfilled XYZ stays held and is
   offered again at the next pass. The view is recomputed; `Healthy`
   ends the pass as `Recovered`.
3. **Plan.** The core calls the margin-rs plan function once, with
   inputs all at this `seq` (N-MG1):
   - the view of `L`;
   - its positions in `Active` instruments only (instrument, kind,
     `Qc`, `M`, mark, `basis`): size in a halted or expiring instrument
     stays open;
   - its reservations, empty after phase 1;
   - the opposite-side book levels (price, contracts) of each such
     instrument, from the best, within the slippage cap, at most
     `liq.max_levels`;
   - the maximum taker fee per instrument (DES-ECON 10.4);
   - the margin rule (DES-ECON 11.2);
   - the policy: the target `liq.target`, the contract step `lot`, and
     the loss budget `B`, the free `INSURANCE` balance at that moment
     (DES-ECON 10.1).

   The plan takes no level that would bring its projected equity below
   `-B`. Its output is a list of reduce-only orders (instrument, side,
   contracts, limit price) in execution order, with the projected
   account.
4. **Execute.** The core checks each plan order: an instrument it
   offered, side opposite to `Q`, size at most `|Q|`, a whole number of
   lots, limit on the tick grid and within the cap. It then sends it as
   a privileged IOC limit (section 8.3). A failed check or a margin-rs
   error is a `Fatal` output (section 2.3). Unfilled size stays open.
5. **Residual.** From the ledger after step 4 and the marks of `t`, the
   core computes the shortfall `X` and decides the outcome, the
   insurance draw and whether auto-deleveraging runs (DES-ECON 11.4).
   Auto-deleveraging closes every futures, perp and option position of
   `L` in the same input, by `InstrumentId`. It first cancels the
   resting orders of each counterparty on that instrument, with cancel
   reason `AutoDeleverage`. A close is not a book trade: no book
   changes beyond those cancels.

Each pass ends with one outcome: `Recovered`, `Open`, `ClosedCovered`,
`ClosedByAdl` or `Uncovered`. A liquidation ends, and `in_liquidation`
clears, when a view is `Healthy` again, or when the account holds no
futures, perp or option position and less than one spot lot of XYZ
after the draw or the auto-deleveraging. Otherwise the account stays in
liquidation and is due again at the next 2.8 view. There is no
escalation and no pass limit: a solvent account below `mm` that faces
an empty book gives one `Open` per mark instant.

**Marks and the slippage cap.** Marks are damped, not immune: future
and perp marks read the book's impact mid through an EMA and a clamp,
option marks are model marks, and the spot mark is `I_t`, which reads
the spot book only under `index.source = spot_book` (DES-ECON 4, 5).
So no plan or spot order trades beyond `liq.max_slippage` from the
mark (`I_t` for spot), a declared value in `[0, 1)`, default 0.05; the
live market declares 0.01 (ADR 0014 section 4.2). On an option the share
is `liq.option_max_slippage` when the run declares it (the live market:
0.05), and the allowance is at least 0.1 % of `I_t` and two ticks, and a
sell never goes below one tick (ADR 0014 section 3).
Levels beyond it are not offered to the plan, and their size stays
open.

**Outputs of one 2.9 input,** in this order:

1. the phase 1 cancels;
2. per account, in `AccountId` order:
   - `LiquidationStarted`, with the view;
   - the outputs of the spot order (section 8.3, outputs 1 to 6);
   - `LiquidationPlan`: the rule id, the orders and the projection;
   - the outputs of each plan order (section 8.3, outputs 1 to 6);
   - the postings;
   - `LiquidationEnded`, with the outcome.

Two more outputs are taped inside an account's block when they occur.
ADR 0014 names them and does not fix their place in the order above;
XM3-12 fixes the taped order inside step 5 before any code (suggested:
the `AutoDeleverage` cancels, `AdlClose`, the `Adl` postings, the draw,
`InsuranceEarmark`, `LiquidationEnded`):

*Fixed by XM3-12 (amendment).* Inside step 5 of one account the taped
order is: the `AutoDeleverage` cancels, by `InstrumentId`, `AccountId`
then `OrderId`; one ADL record for the account (`Y`, `Y'`, `N`,
`N_all`, which are per account, and its closes by `InstrumentId` then
rank); one `AdlClose` core output per side of each close, the bankrupt
side first, addressed to that side's account, which its agent reads
(instrument, lots, the position after, the gross cash, at the mark or
not); the `Adl` postings of the closes; the `Adl` top-up posting, if
any; the `InsuranceDraw` posting, if any; `InsuranceEarmark`, set or
released; then `LiquidationEnded`. A `Recovered` pass releases its
earmark just before `LiquidationEnded`. The `ExecId`s of the closes
continue the input's execution indices after the orders before them.

- the `AutoDeleverage` cancels and one `AdlClose` per instrument: the
  integers `Y`, `Y'`, `N` and `N_all` (DES-ECON 11.4), and per
  counterparty its rank, lots, whether it closed at the mark, and an
  `ExecId` on each side;
- `InsuranceEarmark` (account, amount, set or released), when an
  earmark changes (DES-ECON 10.1).

Sub-step 2.8 emits `LiquidationDue` when at least one account is due
(section 2.2).

**Determinism (section 2.4).** The margin-rs code the core calls uses
checked `rust_decimal` arithmetic and `BTreeMap` only. The adapter
turns integers into `Decimal` exactly and writes ids as fixed-width
decimal strings, so the string order margin-rs uses for ties equals
the numeric order.

**Dust close (XM8-18).** An order below its instrument's `min_qty` is
refused `QuantityOutOfRange`, except when it can only reduce the
account's position on the instrument: it is immediate (market, or a
limit IOC or FOK), so it never rests; its side reduces the position;
and its quantity is at most the position's size. A position smaller
than `min_qty` (left by a clipped reduce-only child, a liquidation or
an ADL) can then always be closed, at market or IOC, in one order or
several, and no such order can open or flip a position: each is checked
against the position the one before it left. The rule applies to every
owner: a liquidation order (IOC) for a position below `min_qty` is
admitted, whole or partial. The order must still be within `max_qty`; a
replace keeps the plain `[min_qty, max_qty]` check, and a resting order
is never a dust close. The gate learns whether the new order is such a
close from the ledger before the order flow runs
(`Admission::closes_position`), so the check stays where the size
limits are checked.

#### 8.3.5 Trigger orders (XM8-15a)

A trigger order rests in the venue until a watched value crosses its
level, then sends a child order. It lives in `xynthex_core::triggers`.

**Input.** `VenueInput::Trigger` is a class 3 input like an order
command: `Place` rests a trigger, `Cancel` removes one by its client id.
A trigger names its owner, account, client id, instrument, side and
quantity; its source (`Mark`, `Last` or `Index`); its comparison (at or
above, at or below) and level in ticks; its child (market, or limit with
a price and time in force); `reduce_only`; and an optional OCO group.
The input body is tag 19 on the tape.

**Placement.** A trigger is refused (`TriggerRejected`) when its session
fails the checks of gateway.md 5.4, its account or instrument is
unknown, its instrument has expired (`Invalid`: nothing would evaluate
or cancel it; a halted instrument is accepted), its quantity, level or limit price is zero, its level or limit
price times the tick does not fit a price, or its owner already used the
client id in the run, for an order or a trigger. Its quantity must also
be within the instrument's static size limits, `[min_qty, max_qty]`
(`QuantityOutOfRange`, the reason an order takes, XM8-18): a trigger
that could only be refused when it fires would leave its position
unprotected. The size check comes after the checks above, as for an
order (a used client id answers `DuplicateClOrdId` first). There is no
dust close for a trigger: it rests, and the position it was placed for
may have grown by the time it fires. The dynamic
checks (collateral, the price band, the position at fire time) stay
with the child when it fires. An accepted trigger
reserves its client id for its owner: no order may take it, and the
child uses it when the trigger fires. No collateral is reserved: the
gate admits the child when it fires. A client id stays used however its
trigger ends; a refused placement takes no id (an order refused past
the duplicate check does take its id: a trigger refusal never does). Client ids are per owner: a cancel of an id the owner
used, whose trigger is gone, is refused with `UnknownTrigger`; a cancel
of another owner's trigger on the account, by an owner that never used
the id, is refused with `NotOwner`.

**Evaluation.** A trigger is evaluated only at one fixed point of each
input: after the input's own outputs. The values are the ones the input
emitted: its trades (`Last`), the `Mark` outputs of a marks step
(`Mark`; an option off its mark interval has none), the `Index` output
of an index step (`Index`). An input that emitted no value of a
trigger's source does not evaluate it, and nothing is evaluated on wall
time, so the fires are a function of the tape alone. `Last` compares in
ticks: at or above against the highest trade price of the input on the
instrument, at or below against the lowest, so a price that printed and
came back in one input still fires. `Mark` and `Index` compare the level
times the tick with the value. A trigger on an instrument that is not
`Active` (halted, expired) is not evaluated and stays resting: a halt
does not consume stops.

**Order.** The crossed triggers fire by source (`Mark`, `Last`,
`Index`), then instrument, then comparison (at or above before at or
below), then crossing order (for at or above, the lower level first; for
at or below, the higher level first), then id; ids follow placement
order. A fired trigger outputs `Fired` with its child's client id and
quantity, cancels the other open triggers of its OCO group
(`Cancelled`, reason `Oco`), then submits its child inside the same
input, with the next execution indices after the input's outputs, as
liquidation orders do (8.3.4). An OCO group is scoped by owner and
account: two sessions of one account that use the same group number do
not cancel each other's triggers (client ids are per owner too). Before
that, a trigger whose session is not open is `Cancelled` with reason
`SessionClosed` and sends no child. A reduce-only trigger is checked
against the position at fire time: its child's quantity is clipped to
the position it closes (a take profit placed for a position that was
partly closed since closes the rest); with the position flat or on the
child's side, no child is sent and the trigger is `Cancelled` with
reason `ReduceOnly`. Between fires, after each input (after the
reduce-only orders, issue #21), an open reduce-only trigger whose
position the input changed and left flat or on the trigger's side is
`Cancelled` with reason `ReduceOnly`, in trigger id order: it could no
longer reduce, and left armed it would close a position opened later.
A position that only shrank keeps its triggers (the clip handles it), and
a trigger placed while flat (a bracket placed before its entry) stays
until its position moves. The pass reads the positions of the open
reduce-only triggers before the input and nothing at all when there is
none, so runs without one keep their outputs. The child is admitted as any order, so its
quantity must be within `[min_qty, max_qty]`; a clipped child below
`min_qty` is admitted only as a dust close (a market child, or an IOC or
FOK limit); a resting limit child below it is refused. The clip sees the
filled position only, not the
account's resting orders: several reduce-only children resting together
(two triggers that fired as limits, say) can add up to more than the
position: the clip reserves nothing against them.

**Refused children.** A child the venue refuses once sent (the gate's
collateral check, a rate limit, the book) ends its trigger: the outputs
are `Fired`, then the core's `Rejected`, and the trigger is gone. A
child output that ends the run stops the cascade, and the input fails as
a liquidation order's would.

**Cascade.** A child's trades are new `Last` values and may cross more
triggers, which join the queue after it. One input fires at most the
cascade cap; each crossed trigger past the cap outputs `Deferred` and
fires first at the next input, before that input's own crossings,
without being checked again, unless its instrument is no longer
`Active`, in which case it stays deferred.

The cap is part of the run's configuration: 64 by default, set by
`trigger_cap` in the R-M2 and R-FULL configurations, and 0 is refused.
A run whose cap is not the default records it in the manifest's trigger
block (schema id 11), the last trailing block, which enters the scenario
hash; a replay builds its venue with the recorded cap. A run with the
default cap writes no block, so its manifest keeps its bytes, and a
manifest that records the default is refused.

**Liquidation and expiry.** When 2.8 makes an account due, its open
triggers are cancelled in the same step, after the due record, with
reason `Liquidation`, as its resting orders are at 2.9. At an expiry,
the expired instruments' triggers are cancelled in the expiry step,
after the cancels of their resting orders and before the expiry record,
with reason `Expired`, under `declared` as under `grid`.

**State.** The trigger table (the last id, the open triggers, the
deferred flags) is venue state. `Triggers::to_bytes` is its canonical
`xenc` encoding and `Triggers::from_bytes` restores it; no state hash
reads it. A property test restores the table at any input against a
model host and checks the same fires; the venue's determinism rests on
the tape: a run with triggers replays from its inputs to identical
outputs. A run that places no trigger outputs no trigger event and skips
the evaluation, so it keeps its tape, its run hashes and its goldens.
Trigger outputs are `VenueOutput::Trigger`, output tag 19 in the stable
encoding.

Every session close (gateway.md 5.5) cancels the session's open
triggers, with or without cancel on disconnect, after the cancels of its
resting orders when the flag is set, in trigger id order, each with
`SessionClosed`: a closed session's trigger could never send its child.
`SessionClosed.cancelled` counts orders only (XM8-15b). The `Fired`
output carries the child's quantity since XM8-15b, which changes its
stable encoding; no golden has a trigger. Every order protocol carries
triggers: WS and REST (gateway.md 13.8), FIX (12.4, 12.6) and SBE (13.6).

### 8.4 Components the core hosts on driver schedules

The core runs these when the driver dispatches their scheduled class 2
inputs. Their formulas are DES-ECON's.

| Component | Driven by |
|---|---|
| Reference prices | index (2.1), TWAP fixings (2.2), marks (2.3), premium samples (2.4) |
| Funding | funding instants (2.5) |
| Lifecycle | expiry: halt and cancel, then settlement (2.6); listings and rolls (2.7). Sets status on leaves and linear slots |
| Collateral views | 2.8, from the marks, funding and settlement of the same instant. Emits `LiquidationDue` when an account is due |
| Liquidation | 2.9, scheduled from the `LiquidationDue` output of 2.8 and not from the configuration (section 8.3.4; ADR 0014) |
| Ledger | updated by every fill, fee, funding and settlement output, and by the insurance draws and auto-deleveraging closes of 2.9 |

**Fundamental process.**

- **Where it runs:** in the driver, as a source with its own stream
  (section 6.2). It pushes class 1 updates at its step interval, which is a
  whole ms.
- **What is recorded:** each update is a core input carrying the process
  output values, so tape replay never recomputes the fundamental.
- **Kernel:** a Xynthex GBM and jump-diffusion kernel built only on `libm`
  and its stream, and therefore `CrossPlatform`. It lives in the
  `xynthex-kernels` crate with `b76` (section 8.5); the driver calls it. This is the UP-7 fallback,
  adopted as the M2 design. The OSL walks run only as test references.
- **Exogenous mode** (ADR 0006, default): the process does not read the
  books and can generate ahead in chunks.
- **Feedback mode** (amended by ADR 0017): the driver reads the committed
  `Trade` outputs of the declared instrument kinds directly, with no
  latency and no delivery path, over `[t_(n-1), t_n)` for step `n`, and
  adds the clamped linear impact term of ADR 0017 section 2.
- **Manifest:** it records the mode and the information model.

### 8.5 Exchange Black-76 in the core

Exchange option marks (and, from M3, IV) are core values: they feed
collateral and therefore order acceptance (DES-ECON 8.1). They are computed by a Xynthex
`b76` module that the core calls, never by OptionStratLib.

- **Where it lives:** the `xynthex-kernels` crate (X-M2 plan section 2,
  D3). It follows the core rules except the float ban: it is the only
  venue-function crate that admits `f64`, and its `clippy.toml` forbids
  every `std` transcendental, so `libm` is the only route. The core crates stay
  float free. "The core `b76`" elsewhere in this document means this
  module.

- **Functions:**
  - normal CDF `N(x) = 0.5 * libm::erfc(-x / sqrt(2))`;
  - `exp` and `ln` from `libm`;
  - `sqrt` and the four basic operations from IEEE.
- **Pinned `libm`:** the exact version is recorded in the manifest and
  enters the core fingerprint (section 10.2). A bump changes bits on every
  platform alike, so it must also change the fingerprint.
- **Number boundary:** inputs arrive as `Decimal` and are converted to `f64`
  at one boundary, the `xynthex-kernels` API; outputs are converted back
  and rounded at publication. For XM2-10 and XM2-14:
  - each conversion is specified, correctly rounded from the exact value
    (for example `Decimal` to the nearest `f64`, ties to even). If it uses
    `rust_decimal`'s `to_f64`, the `rust_decimal` version is part of the
    core fingerprint (section 10.2);
  - dependencies point one way: `xynthex-kernels` may depend on
    `xynthex-types`, never on `xynthex-core`; `xynthex-core`,
    `xynthex-agents` and `xynthex-driver` depend on `xynthex-kernels`.
  Both rules are DES-ECON 2.
- **IV (X-M3):** with the `book` volatility source (DES-ECON 6.6, 6.7)
  the core inverts option mids. The solver lives in
  `xynthex-kernels::iv` and is a fixed algorithm in which every
  operation is on the allowlist, so the whole iteration is identical on
  every platform, not only its result (DES-ECON 8.3 requirement 2).
  Inputs `F' > 0`, `K' > 0`, `tau_eff > 0`, the target `c*` of the
  out of the money side and `v_max`, converted at the number boundary
  above.
  - **Price in `v`.** `P(v)` is the undiscounted price of that side from
    `undiscounted(F', K', v, 1.0)`, the `b76` kernel with
    `sigma = v` and unit time, so `sigma * sqrt(1) = v` exactly. The
    slope is the `libm` vega in `v`,
    `P'(v) = F' * phi(d1)`, with `d1 = ln(F'/K') / v + v / 2`,
    `phi(x) = libm::exp(-x * x / 2) / SQRT_2PI` and
    `SQRT_2PI = 2.5066282746310002` (the `f64` nearest to `sqrt(2 pi)`).
  - **Cap check.** If `P(v_max) <= c*`, fail with `AboveCap`.
  - **Bracket.** `lo = 0`, `hi = v_max`.
  - **Seed.** `v_0 = SQRT_2PI * c* / sqrt(F' * K')` (Brenner and
    Subrahmanyam on the geometric mean). If `v_0` is not in the open
    interval `(lo, hi)`, `v_0 = hi / 2`.
  - **Step `n` (`n = 0, 1, ...`).** Compute `f = P(v_n) - c*`.
    1. If `f == 0`, return `v_n`.
    2. If `f > 0`, `hi = v_n`; otherwise `lo = v_n`.
    3. Newton candidate `x = v_n - f / P'(v_n)`. It is accepted when
       `P'(v_n) > 0`, `x` is finite and `lo < x < hi`. Otherwise
       `x = lo + (hi - lo) / 2` (bisection), and the step is recorded as
       a bisection step.
    4. If `|x - v_n| <= tol_v * x` or `hi - lo <= tol_v * hi`, return
       `x`. The tolerance is relative to `v`, so it bounds the relative
       error of `sigma = v / sqrt(tau_eff)` alike for every `tau_eff`.
    5. If `n + 1 = n_max`, fail with `NoConvergence`. Otherwise
       `v_{n+1} = x`.

    Defaults `tol_v = 1e-12` (relative) and `n_max = 200`, declared in the manifest
    with the other `book_vol` parameters. The comparisons and their order
    are part of the algorithm: changing either is a new solver version.
  - **Why it terminates.** `P` is strictly increasing in `v` for
    `v > 0`, and `lo < v* < hi` holds after the cap check. Each step
    keeps the root in the bracket and either shrinks it by Newton or
    halves it. Bisection alone needs about `log2(v_max / (tol_v * v*))`
    steps: about 60 when `v*` is at least `v_max / 2^20`, which the
    bounds of DES-ECON 6.6.1 make the usual case. Accepted Newton steps
    do not halve the bracket, so `n_max` is a cap, not a proven bound;
    reaching it is the typed failure `NoConvergence`.
  - **Output.** `sigma = v / sqrt(tau_eff)` in `f64`, converted to
    `Decimal` as for prices and rounded half to even to `decimals.iv`
    (DES-ECON 6.6.1).
  - **Determinism.** `libm::log`, `libm::exp` and `libm::erfc`, `sqrt`
    and the four basic operations, in the order above, with no fused
    multiply-add (Rust does not contract `f64` expressions). The solver
    exposes its path (each `v_n`, `f`, slope and step kind) to tests,
    and XM3-09 golden-tests the path as a whole on both targets.
- **Model:** the forward `F_A`, the volatility and the effective time to
  expiry are DES-ECON 6.
- **Tests:**
  - golden vectors checked against a high-precision reference for accuracy;
  - the cross-architecture CI job (section 9) for bit equality;
  - property tests for put-call parity and monotonicity.

OptionStratLib's `black_76` and `big_n` (DES-ECON 8.2) remain available to
agents and analytics. There they set the agent's tier (section 5.6) and
never touch a core value.

## 9. Determinism enforcement

1. **Lints:** `clippy.toml` in the core and agent crates sets:
   - `disallowed-methods`: `SystemTime::now`, `Instant::now`,
     `std::thread::spawn`, `Uuid::new_v4`, `rand::rng` and
     `rand::thread_rng`;
   - `disallowed-types`: `std::collections::HashMap`, `HashSet` and
     `dashmap::DashMap`.

   A CI grep gate in the core crates rejects `std` `f64` transcendental
   calls (`.exp(`, `.ln(`, `.powf(`, `.sin(`, and so on), where clippy
   cannot express the ban.
2. **Golden scenarios:** small fixed scenarios, with a stored input hash
   and output hash, checked on every MR.
3. **Cross-architecture job:** CI runs the golden scenarios on x86_64 Linux
   and aarch64 macOS and compares the hashes. This is the M2 exit criterion
   as a test.
4. **Replay equals live:** for each golden scenario, replaying the input
   tape yields the recorded output hash.
5. **Mode independence:** one input tape gives the same output hash
   whether replayed under AFAP or paced with a high `k`.
6. **Observer neutrality:** adding an agent that subscribes to everything
   and never submits leaves the input and output hashes unchanged.
7. **Stream independence:** adding an agent does not change any other
   agent's draws (property test on stream keys).
8. **Differential book test:** the per-book command stream extracted from a
   tape is replayed through orderbook-rs `ReplayEngine` with the same
   config. The resulting snapshot must match the Xynthex book. Linear books
   only.
9. **Error-after-fills prefix:** a property test on both backends
   generates IOC remainders, STP `CancelTaker` after non-self fills,
   collar market orders on thin books, and crossing replaces. For every
   input it checks four things:
   - the committed trades appear exactly once in the outputs;
   - output fill quantity equals the quantity removed from the touched
     levels;
   - the ledger reconciles;
   - each engine `TradeResult` is consumed once, and each of its trades
     maps to one `TradeId`.
   For linear books, the outputs also match orderbook-rs
   `SequencerResult::from_submit_failure` for the same command, a
   differential check.
10. **STP makers:** tests for `CancelMaker` and `CancelBoth` on both
    backends, each with own and foreign makers on one level, including own
    makers ahead of and behind foreign ones and own makers across several
    levels the sweep touches. Each checks:
    - the cancelled own makers are reported once, with reason
      `SelfTradePrevention`;
    - foreign makers fill normally;
    - order table, reservations and L2 match the book;
    - each case is compared with an attached orderbook-rs
      `OrderStateTracker` on a `SimBookClock` (linear books), whose
      `Cancelled { SelfTradePrevention }` entries must equal the reported
      set.
11. **Replace and id reuse:** on both backends, check five cases:
    - a same-price size-down keeps queue position, behind earlier orders
      and ahead of later ones at the level;
    - a size-up and a price change go to the back;
    - a crossing price change fills on the committed path;
    - a cancelled `OrderId` is accepted again on the same book (linear
      book and OCOB leaf);
    - on a linear book, a forced second `TradeResult` in one call is
      `Fatal`.
12. **Tape robustness:** the decoder is fuzzed, and there are rejection
   tests for every incompatibility in section 10.3.
13. **Books outside class 3 (ADR 0014):** a property test checks that
    outside class 3 books change only in 2.6 and 2.9, and that each
    sample of 2.1 to 2.8 at `t` equals the books before `t` (section
    2.2, rule 2). The other liquidation tests are in ADR 0014 section 7.

## 10. Tape, manifest and replay oracle

This section meets the M1 requirement from vision section 7.

### 10.1 Layout

A run directory contains:

| File | Content | Hashed |
|---|---|---|
| `manifest.xm` | canonical manifest (section 10.2) and its hash, two frames; a JSON rendering (`manifest.json`, not authoritative, never read back) is generated beside it for people to read | `manifest_hash` |
| `inputs.xt` | framed input records: header `(seq u64, t u64, class u8, sub u8)` then the body; the frame kind is the input kind; seqs start at 1 | `input_hash` |
| `outputs.xt` | framed output records: header `(seq u64, out_index u32)` then the event; `out_index` is contiguous from 0 within each input | `output_hash` |
| `index.xt` | after the last output of every input whose seq is a multiple of 65,536, and at the seal, a checkpoint `(seq, input bytes and running hash, output offset (absent when outputs are hashed only), output bytes and running hash)` | no |
| `diag/` | wall times, transport timestamps, gateway session details, lag reports, agent traces, engine-internal id maps. Files: `driver.jsonl` (anchors, admissions with wall times, lag samples, items admitted but not dispatched at the seal), `gateway.jsonl` (connections, logons, transport timestamps, edge rejects, slow consumer drops), `config.json` (queue capacities and listeners, no credential); `docs/design/gateway.md` section 10. Never read back by replay | no |

A frame is `[len u32 LE][kind u16 LE][payload][crc32c u32 LE]`. `len`
counts the kind and the payload (`2 + payload length`, at most 16 MiB), and
the CRC is `crc32c(len || kind || payload)`, so a damaged length is caught
too. The CRC catches corruption. The hashes are the oracle.

Reading a file stops cleanly after its last complete frame. A file that
ends inside a frame has a torn tail, which only an unsealed (interrupted)
run may have; a complete frame with a bad length or CRC is corrupt and is
never treated as a tail. A sealed run records the byte length of each
stream, so a torn sealed stream is corrupt.

**Writing** (the bench-1 section 5 proposal, adopted):

- **Append before apply.** Each input is appended, with its seq, before the
  core applies it; its outputs follow in order, and an explicit end of
  input closes it. The writer enforces contiguous seqs and a key
  `(t, class, sub)` that never decreases.
- **Staging.** Frames are staged in 64 KiB chunks. A flush writes the input
  chunk, then the output chunk, and only then adds them to the running
  hashes, so a hash never covers bytes that failed to reach the file. The
  hash equals a frame by frame hash.
- **Flush and seal.** Both streams are flushed at every checkpoint, when a
  chunk is full and at the seal; the index is written after them. The seal
  writes the last checkpoint and replaces the manifest with the one holding
  the results, through a temporary file and a rename, so a crash leaves
  the old manifest or the new one. A failed write poisons the writer: it
  accepts nothing more and cannot seal.
- **Loss scope.** An interrupted run loses at most its staged chunks, plus
  what the OS had not written unless the run asks for durability (`fsync`
  at every flush and of the directory at the seal).

`outputs.xt` can always be regenerated from the inputs. Runs may skip
persisting it and keep only `output_hash` and the index; replay can still
localise a divergence to a 65,536-seq window.

**Canonical encoding (format `xenc/1`):**

- specified by Xynthex, with golden vectors;
- integers are fixed-width little endian;
- enums are a `u16` tag plus the payload, and tags are append-only;
- sequences are a `u32` length plus the elements;
- strings are UTF-8 with a `u32` length;
- an optional value is a `u8` flag plus the value;
- no maps, only sorted sequences (strictly increasing);
- a `Decimal` is its scale (`u8`, at most 28) then its mantissa (`i128`,
  magnitude below `2^96`); the scale is part of the value, and zero has no
  sign;
- no `f64` in core records.

`xenc` lives in `xynthex-types` (no IO, no hashing), so the core encodes its
records without depending on the tape. Decoding is strict and total: it
never panics, rejects any byte string that is not a canonical encoding and
any trailing bytes, checks every length against the remaining input before
allocating, charges allocations to a budget proportional to the input, and
limits nesting.

The encoding is defined by this specification, not by a serializer
library's version, unlike bincode 1 and bincode 2, whose encodings differ.

**Hash:** BLAKE3, streamed over the concatenated frames of a file (CRC
fields included). BLAKE3 is a fixed specification, so the crate version
does not change values.

### 10.2 Manifest

Recorded at run start; the results block is written at close.

| Group | Fields |
|---|---|
| Format | `tape_format` version, `xenc` version, hash algorithm |
| Run | `RunId`, run seed, simulated start instant, stop condition, clock mode and initial speed factor (information only), run determinism tier (`External` when the run has an ingress queue or a controlled agent), whether external participants were admitted (true when the run has an ingress queue, set at start; a mode and entry property of `serve`, not of declared accounts, which are inert without a queue: gateway.md 3.5), run limits (the most class 4 events per instant, section 2.3; in lockstep, the most commands one agent may submit for one decision delivery, `max_commands`, `docs/design/lockstep.md` 4.1, recorded in the lockstep group) |
| Lockstep | present only when the run has a controlled agent (`docs/design/lockstep.md` 8), the tape readable home of the controlled agents: `max_commands`; per run, the evaluation `role` and `training_ref`; per controlled agent in ascending `AgentId` order, its id (the `controlled` flag) and its `policy_hash` (`docs/design/registry.md` 2.3). The controlled ids enter the scenario hash; `role`, `training_ref`, `policy_hash` and `max_commands` never do |
| Benchmark | present only for an in process baseline or tuning run of the reference benchmark (`docs/design/registry.md` 12.2; DES-BENCH 10.1): role `Baseline` or `Tuning`, `training_ref`, the baseline id, the parameter point and its hash, the fixed baseline parameters (`n_active`), the slot `AgentId`s and accounts. Never in the same manifest as a Lockstep group. It enters the manifest hash and never the scenario hash |
| Build | Xynthex version and git commit, dirty flag (registry runs refuse a dirty build), `rustc` version, target triple, profile and opt level, enabled features, BLAKE3 of `Cargo.lock` |
| Dependencies | exact version and `Cargo.lock` checksum of every crate in the core set: orderbook-rs, pricelevel, option-chain-orderbook, rust_decimal, `libm` (exact version: the core's transcendental functions, section 8.5), uuid (the UUIDv5 trade namespaces of section 7.1), blake3, crc32c, chrono and expiration_date (the leaves' expiry instants), margin-rs and `thiserror` (ADR 0014: the margin rule and the liquidation plan the core calls, sections 8.3 and 8.3.4), and optionstratlib with its sub-crates (optionstratlib-core, -math, -pricing, positive, financial_types, option_type), which OCOB links but the core never calls; and, separately from the core set, the agent crates and optionstratlib when agents use it |
| Core fingerprint | BLAKE3 of (`tape_format`, `xenc` version, git tree hash of the source directories of the core crates `xynthex-types`, `xynthex-core`, `xynthex-kernels` and `xynthex-tape`, the core set's checksums including the exact `libm` version, the build configuration that can change core bits (`rustc` version, profile, opt level and enabled features), the config schema version) |
| Initial config | instrument set and specs; microstructure (fees, tick, lot, size limits, STP, rate limits, latency models); accounts and initial balances, with each external account's flag, fixed inbound latency, session limit, default cancel-on-disconnect and feed (gateway.md 7.1; credentials are never here); external market data feeds; reference price methods, TWAP and funding parameters, r and q (DES-ECON); lifecycle calendar; the margin, liquidation and insurance fields listed below (ADR 0014) |
| Agents | per agent: id, account, kind, crate and version, parameters, determinism tier, subscriptions, latency config, `DirectView` flag. There is no per agent `controlled` flag: the agents block is owned by its scenario and opaque to the tape, so which agents are controlled, each controlled agent's `policy_hash`, and the run's evaluation `role` and `training_ref` (`docs/design/registry.md` 2.3) are in the lockstep group |
| Fundamental | process and parameters, stream key, exogenous or feedback mode with its method, information model: which agents observe it, with what latency and noise (ADR 0006) |
| Results | last seq, input count, final `t` (of the last taped input), `input_hash`, `output_hash`, the byte length of each stream, whether outputs were persisted, end reason (`Completed` when the queue drains, `Stopped`, `Fatal { seq }`, `Aborted { cause }` with cause `Schedule` (the driver's error, `xenc` encoded), `Class4Limit { t, limit }`, `SeqExhausted` or `HubGone` (the gateway's hub is gone, XM4-09; gateway.md 6.1); section 2.3); for a lockstep run, the decision count of each controlled agent and the lockstep end (`Terminated`, `Truncated` or `Abandoned` when the controller ended the run, absent otherwise; `docs/design/lockstep.md` 6) |

**Build outside git.** `xynthex-scenarios/build.rs` records the Build
group and the fingerprint's source trees. In the git workspace (the
workspace `Cargo.lock` exists and git knows `crates/xynthex-core` at
HEAD) they are measured: git and the workspace lock, as above, and a
workspace build gives the same values as before this rule. From an
unpacked `.crate` (crates.io or `cargo package`), with no work tree,
they are declared by the package and not measured. `Cargo.lock` is the
lock packaged with `xynthex-scenarios`: not the workspace lock and not
the lock of the binary being built, so its BLAKE3 differs from a
workspace build's at the same commit while the core set entries are
equal. The commit and dirty flag are `git.sha1` and `git.dirty` of the
`.cargo_vcs_info.json` of `xynthex-scenarios` (`unknown` and dirty when
it is absent or names no commit). The tree of each core crate is the
marker `crate-<version>`, the version in that lock. Cargo does not read
that lock when `xynthex-scenarios` is a dependency, so these values
describe what was compiled only for a build from crates.io sources with
`--locked` (`cargo install xynthex-cli --locked`); nothing checks it,
and a patched or unlocked build records the same values. A packaged
build can run, replay and `registry verify`; `registry add` refuses it
(`docs/design/registry.md` 4.1 step 4). `rustc` is the version of the
compiler that built the crate, in both origins. A workspace tree without
git (a source archive) does not build.

`serde_json`, which renders `manifest.json`, is not in the core set: the
JSON view is never read back and enters no hash.

**Margin, liquidation and insurance fields (ADR 0014).** They are part
of the initial config, so they enter the manifest hash. margin-rs is a
direct dependency of `xynthex-core`; its exact version and checksum are
in the Dependencies group (ADR 0008).

| Field | Meaning | Default |
|---|---|---|
| `margin.rule` | id and version of the admission and margin rule (DES-ECON 11.2) | the scenario rule; proposed id `xynthex-scenario-pm`, version 1, fixed by the margin-rs release that carries it. Under the D4 fallback it names the per-position rule of DES-ECON 11.2 |
| `pm.*` scenario grids | three vectors of exact decimals: the `im` price moves, the `mm` price moves and the volatility moves | `im`: `[-0.10, -0.05, 0, 0.05, 0.10]`; `mm`: `[-0.05, -0.025, 0, 0.025, 0.05]`; volatility: `[-0.25, 0, 0.25]` |
| `pm.short_option_floor_im` | rate of the short option floor `F` in `im` | 1 % |
| `pm.short_option_floor_mm` | rate of `F` in `mm` | 0.5 % |
| `pm.linear_spread_floor_im` | rate of the linear spread floor `G` in `im` | 1 % |
| `pm.linear_spread_floor_mm` | rate of `G` in `mm` | 0.5 % |
| `liq.max_slippage` | the furthest a liquidation order trades from the mark (`I_t` for spot), in `[0, 1)`; the live market declares 0.01 (ADR 0014 section 4.2) | 0.05 |
| `liq.option_max_slippage` | the same for an order on an option, a share of its mark, in `[0, 1)`; the live market declares 0.05. Recorded around the fundamental block, R-FULL version 24, only when declared | unset: `liq.max_slippage` |
| `liq.bankrupt_wait` | how long an account with positions may have a shortfall before auto-deleveraging closes them, the fund paying first, above zero; with it the fund is shared by the shortfalls it does not cover together (ADR 0014 section 5.1); the live market declares 30 s. Recorded around the fundamental block, R-FULL version 26, only when declared | unset: no bound |
| `liq.max_levels` | the most opposite-side book levels per instrument offered to the plan | required: a manifest without it is refused with a typed error |
| `liq.target` | where the plan stops: `Maintenance`, the `Default` exit condition `cash >= 0` and `collateral >= mm` (DES-ECON 11.1), or `Flat` | `Maintenance` |
| `liq.order` | the order of the plan's positions (ADR 0014 section 4.1, D12, xynthex#2): `largest-mm`, maintenance requirement largest first, ties by instrument id, as margin-rs orders it; or `cash-first`, the cash a close at the mark brings largest first. `cash-first` is refused at validation until a margin-rs release offers the ordering, so no config schema version records the field yet and every manifest of versions 2 to 10 reads as `largest-mm` | `largest-mm` |
| `adl.max_shift` | the cap on the auto-deleveraging price shift, in `[0, 1)` | 0.10 |
| `insurance.endowment_usdc` | the `INSURANCE` endowment posted at `t_0`, `>= 0` (DES-ECON 10.5) | required: a manifest without it is refused with a typed error |

ADR 0014 names the three grids only as "the grids"; XM3-13 fixes their
field names under `pm.`.

**Reading an X-M2 manifest.** These fields raise the config schema
version. A manifest of the earlier version has none of them and means
the M2 per-position rule (DES-ECON 11.2) with no liquidation: no 2.9
input, no fund endowment. The X-M2 goldens therefore keep their input and
output tape hashes. Their core fingerprint still changes with the core
source tree, so the goldens are recorded live in the test, as in X-M2,
and never replayed from a stored tape.
The required fields above are required only at the new version.

**Config schema versions.** The rule for readers and writers:

- A writer always writes the newest config schema version it knows. That
  version is the block version of the three configuration groups and the
  config schema version of the core fingerprint.
- A reader accepts every version from 2 up to its own, and decodes each
  with that version's layout and that version's meaning. The dispatch is
  explicit, one arm per version. A version above the reader's own is
  refused with a typed error naming the block, its schema id and its
  version; so are three groups that do not share one version.
- Version 1 was debug text. It is refused, and no reader will accept it.
- Version 2 is the R-M2 blocks below. It means the M2 per-position rule
  and no liquidation, as "Reading an X-M2 manifest" states, and
  `lifecycle.listing = declared`.
- Version 3 (XM3-06) appends to the version 2 initial config the
  lifecycle fields below: one optional grid record, absent for
  `declared` and complete under `grid`. A record cut short is refused as
  a block that does not decode.
- Version 4 (XM3-08) appends the reference record: `option_mark_interval`
  and `index.source` with the spot book fields (DES-ECON 4 and 5). A
  version 2 or 3 manifest reads with their X-M2 values, 1 s and
  `fundamental`, which the pinned constants also carry; a version 4
  record overrides those two constants for the run. The same slice adds
  `T_last` to the rule 2 forward record (DES-ECON 6.3), which changes the
  stable encoding of that record under `declared` too, and so the core
  fingerprint; no golden has a rule 2 forward, so no golden hash
  changes.
- Version 5 (XM3-13) appends the risk record to the initial config:
  `margin.rule` with the margin-rs version and checksum, `pm.*`, `liq.*`,
  `insurance.endowment_usdc` and `adl.max_shift`. A version 2 to 4
  manifest reads as `xynthex-m2/1` with no liquidation and no fund.
- Version 6 (XM3-20a) appends `option_mark.vol_source` with its
  `book_vol.*` (DES-ECON 6.6.6, XM3-09) to the initial config, absent
  for `fundamental`, and the relation arbitrageur's record (XM3-17) to
  the agents group, absent when it is off. A version 2 to 5 manifest
  reads as `fundamental` with no relation arbitrageur. Every decoded
  field is validated before a venue or an agent is built from it, so a
  manifest with a valid hash and an out-of-domain value is refused,
  typed, and never panics a replay.
- Each later slice that adds manifest fields takes the next number.
- Whatever a version fixes without recording it as a field is part of
  that version. Changing it is a new version, never an edit in place.

Today versions 2 to 6 exist, and the writer writes 6. Accepting an older version in the
configuration reader does not by itself make an old run directory
replayable: the core fingerprint is checked first (section 10.3 step 1),
and it changes with the config schema version and with the core source
tree.

**The three configuration groups as built (XM3-01).** "Initial config",
"Agents" and "Fundamental" are opaque blocks to the tape: each has a
schema id, a schema version and the owner's `xenc` bytes, and all three
are inside the manifest frame, so the manifest hash covers them. The
owner today is the R-M2 scenario (`xynthex-scenarios::run_files`), and at
version 2 its blocks hold:

- **Initial config:** the expiry, the TWAP window, the funding interval,
  the strikes, the instrument set (every spec with its seed mark, in id
  order), and the scenario's constants: the trade namespace, the margin
  rates, the publication decimals, the fee schedules, the endowments, the
  reference price and funding parameters, and the latency models of the
  feed, the marks, the agents' inbound path and their reports. The seed
  and the stop are in the run group.
- **Agents:** the arbitrageur's `tau`, the noise trader's period, and per
  agent its id, account, kind, crate and version, determinism tier,
  decision latency and `DirectView` flag. From version 6, the relation
  arbitrageur's record: `tau`, the package, the deadline, the option fee
  cap, the funding interval, the basis intervals, the unwind retries, the
  scan interval, the slippage of each leg kind and the relation set. Its
  endowment (`RELARB_ENDOWMENT` in `rm2`) is not recorded: it is a
  constant of the version: changing it is a new version.
- **Fundamental:** the process and its parameters, the start, the step,
  the stream id, the mode (0 exogenous, 1 linear impact, ADR 0017) and
  the tier. An R-M2 run with feedback (XM6-23) writes its fundamental
  block at version 12 (`CONFIG_SCHEMA_RM2_FEEDBACK`; 11 stays reserved for
  `liq.order = cash-first`): mode 1 and the
  feedback record, whose `base` is the version of the other two blocks;
  every other R-M2 fundamental block reads as `exogenous`.

**The R-FULL groups (XM3-20b).** R-FULL and R-M3 (the X-M3 gate
scenario, an R-FULL configuration on a compressed calendar) have run
files of their own, with schema ids 4 (initial config), 5 (agents) and
6 (fundamental), version 1. `xynthex replay` tells them from R-M2's by
the initial config's schema id.

- **Initial config:** the warm-up and measured spans, the calendar
  (`calendar.day`, anchor instant and date, expiry time of day, listing
  lead), the TWAP window, the funding and premium intervals, `S_0` and
  `strikes.*`, `allow_roll`, and the scenario constants shared with R-M2.
  The start and the stop are in the run group.
- **Agents:** the options makers' requote interval, refresh and ladder,
  the counts of options makers, extra feeds, latency agents and noise
  traders, whether the parity arbitrageur runs, the relation
  arbitrageur's record (as R-M2's version 6), and every agent id.
- **Fundamental:** as R-M2's, with `S_0 = 1000`. The fundamental block
  of a feedback run (XM6-13, ADR 0017 section 2) is version 7: mode 1 (`linear-impact`) and
  the feedback record (`base`, `lambda`, the instrument kinds as bits 0
  spot, 1 perpetual, 2 dated future, bit 3 that only what the makers
  take counts and they quote by it, ADR 0017 section 2.2, bit 4 that their options
  count by the delta and trend followers do not count, section 2.3, and the cap), with the initial
  config and agents blocks (and the library extension) at version `base`
  (4, 5 or 6). Versions 1 to 6 read as `exogenous`. A run with a
  market profile (XM8-26) writes the fundamental block at version 12,
  below.

**As implemented (XM8-26).** A run with a market profile
(`RFullConfig::market`, set by the `serve` presets `seconds` and
`short`) records it in the fundamental block at version 12
(`RFULL_CONFIG_SCHEMA_MARKET`): the fundamental record, then `base` (the
version the run would write without a profile), the feedback record of a
feedback run or none, and the profile: the linear makers' size per book
kind (spot, future, perpetual), half spread and ladder, the options
makers' half spread, the `fundamental` mark surface (`sigma_base`, `a`,
`c`, `f_min`, `f_max`, `tau_ref`, `beta`) and the noise traders' weights
of the spot book, a future and the perpetual. Version 12 is the
fundamental block only: the initial config and agents blocks (and the
library extension) stay at `base` (4, 5, 6, 10 or 11), so it composes with
external feeds, library, lockstep and baseline runs and with feedback.
It is written only with a profile, so every other manifest is unchanged.
The reader refuses initial config or agents blocks at 12
(`ConfigSchema`), a `base` that is not the other blocks' version or not
one of those five (`market.base`), a feedback record that disagrees with
the block's mode (`fundamental.mode`), and a profile that
`MarketProfile::validate` refuses (`market.*`: a size whose ladder
exceeds the pinned inventory limit, a half spread whose pinned skew
reaches 1, a weight outside `1..=1000`, a surface out of its bounds).

**As implemented (QA item 58).** A run with a market profile that funds
on the epoch grid (`RFullConfig::funding_on_grid`, set by the `serve`
presets `seconds` and `short`) writes the same fundamental block at
version 14 (`RFULL_CONFIG_SCHEMA_MARKET_GRID`): the bytes of version 12,
whose version says that the premium samples and funding instants are on
the epoch grid of their intervals (ECON 15.3) rather than counted from the
start, and that a grid instant at the start is paid at the first mark
instant, one second in (the run that ends on it never pays it; ECON 15.3,
as implemented). A version 12 block reads back as funding `H` after the start, so
every run recorded before replays as it ran. The reader applies the
refusals of version 12; the writer refuses the flag without a profile or
in a continuous run (version 13, which funds on the grid anyway), and
`RFullConfig::validate` refuses it there too (`funding_on_grid`). The
flag is not part of the soft continuity identity (`serve`), so the first
run of a build with it continues the carry of a run without it.

**As implemented (makers and takers of a run).** A run with a market
profile and a population of its own writes the fundamental block at
version 15 (`RFULL_CONFIG_SCHEMA_MARKET_POPULATION`): a roster of linear
makers (`MarketProfile::has_roster`: extra makers on a linear book, or a
refill delay of the base makers), a taker population
(`RFullConfig::takers`), or both, as the `serve` presets `seconds` and
`short` with `MarketProfile::ACTIVE` and `TakerProfile::active`. The block
is the bytes of version 14 followed by two records, either empty when the
run has none:

- the roster: the base makers' refill delay and three lists (the spot
  book, each future, the perpetual) of makers, each with its levels
  (`u32`), step, size and size step (`u64`), half spread and skew
  (decimals), inventory limit (`u64`), requote threshold (decimal) and
  refill delay; decimals are normalised;
- the taker population: five lists (noise traders, signal takers, limit
  order takers, parity arbitrageurs, relation arbitrageurs), each entry
  with its parameters and, for an arbitrageur, its market data, order and
  report latencies (`run_files.rs`, `TakersRecord`).

It funds on the epoch grid as version 14. The ids of the extra makers
(10,001 to 10,056) and of the takers (4,001 to 4,400) are in the agents
block with every agent's (`ids`), so they enter the scenario hash there
as well. A run with neither keeps version 12 or 14, so every run recorded
before reads back with one maker a book and B4's noise traders and
replays as it ran. The reader applies the refusals of version 12, and
refuses more than eight makers on a book, a roster that
`MarketProfile::validate` refuses (`market.linear_makers`,
`market.linear_refill`) and a population that `TakerProfile::validate`
refuses (`takers`); a version 15 block with both records empty is not
what the writer records and is refused (`ConfigMismatch`). The writer and
`RFullConfig::validate` refuse a roster or a population without the
funding grid or in a continuous run. Neither is part of the soft
continuity identity (`serve`), which keeps the text it hashed before, so
the first run of a build with them continues the carry of a run without
them.

**As implemented (market activity, feat/volume-activity).** A taker
population with a market activity (`TakerProfile::activity`, set by
`TakerProfile::live` for the `serve` presets `seconds` and `short`)
writes the fundamental block at version 16
(`RFULL_CONFIG_SCHEMA_MARKET_ACTIVITY`): the bytes of version 15 followed
by the activity record: the process (grid step, half life, excitation
half life as durations; standard deviation, excitation cap, normaliser,
floor and cap in thousandths as `u32`; the 24 hourly values as `u16`)
and the triggers (the index move threshold in hundredths of a basis point
and its jump, the perpetual's and spot's lot thresholds as `u64`, the
trade jump and the largest jump). It funds on the epoch grid as versions
14 and 15. The reader refuses a version 16 block without a taker
population, with another number of hours, or with an activity that
`ActivitySpec::validate` refuses (`takers.activity`). A population
without an activity keeps version 15, byte for byte, so every run
recorded before replays and re-simulates at the base rates; the activity
is not part of the soft continuity identity.

**As implemented (arbitrage desks, feat/arb-packages).** A taker
population with the arbitrage desks' terms (`TakerProfile::arbitrage`,
set by `TakerProfile::live`) writes the fundamental block at version 17
(`RFULL_CONFIG_SCHEMA_MARKET_ARBITRAGE`): the bytes of version 16
followed by the desks' taker rate in basis points (`Decimal`). It funds
on the epoch grid as versions 14 to 16. The reader refuses a version 17
block without a taker population, or with a rate outside `[0, 10000]`
(`takers.arbitrage`); a population with the terms needs the activity. A
population without the terms keeps version 15 or 16, byte for byte, so
every run recorded before replays and re-simulates with its arbitrageurs
as they ran; the terms are not part of the soft continuity identity.

**As implemented (live market, feat/liquidation-impact).** A run with a
transient order flow impact (`RFullConfig::impact_half_life`, ADR 0017
section 2.1; the `seconds` and `short` presets) writes the fundamental
block at version 18 (`RFULL_CONFIG_SCHEMA_MARKET_IMPACT`): the bytes of
version 17, whose market record carries the feedback record
`linear-impact` with mode 1, followed by the half life in fundamental
steps (`u32`). The half life needs the arbitrage desks' terms and the
term; the reader refuses a zero half life or one beside an exogenous
mode (`feedback.half_life`). A run whose impact level is bounded
(`RFullConfig::impact_level_cap`, the live presets since 1.2.26) writes
version 19 (`RFULL_CONFIG_SCHEMA_MARKET_IMPACT_CAP`): version 18's bytes
followed by the bound (`Decimal`, `feedback.level_cap` outside
`(0, 2]`). A run without one keeps version 17 or the
one before, byte for byte. A run whose taker population has value agents
(ADR 0029, the live presets) writes version 20
(`RFULL_CONFIG_SCHEMA_MARKET_VALUE`): version 19's bytes followed by the
list of agents, refused when empty or beside an unbounded impact
(`takers.value`). A run in which a maker has a weight of the fair price or takes lots past its limit, a
maker of several books requotes a series whose mark left its quotes, or the marks
of the futures have a basis rule of their own (ADR 0035), writes version 25 (`RFULL_CONFIG_SCHEMA_MARKET_FAIR`): the version and the
bytes of the block of the same run without any, followed by the
weight and the lots past the limit of each maker of spot, of each future and of the perpetual, by whether
each maker of several books has that rule, and by the basis rule of the futures, if
it has one (`RFullConfig::futures_basis`, only in a run that rolls): the half life in ns (whole seconds up to an
hour), the furthest from the forward (up to 0.05) and the largest step (up to the furthest), both as fractions of the index. One with none of the four, or with another number of them than makers, is refused, and so is the
rule for a maker without an own move (version 22). The
reserve accounts of version 23 go around it, and it goes around versions 24 and 26 (below). The live presets' liquidation and insurance
fund (ADR 0014 section 4.2) move no version: they are the risk record of
the initial config block, present from version 2. The exception is a
slippage cap of its own on options (`liq.option_max_slippage`, which the
live presets declare): that record has no version of its own, so the cap
goes around the fundamental block, at version 24
(`RFULL_CONFIG_SCHEMA_OPTION_SLIPPAGE`), as the version and the bytes of
the block the run has without it, then the cap (`Decimal`). A reader that
does not know it refuses the run. The reader refuses a cap outside
`[0, 1)`, one beside no liquidation, and a block inside of version 23 or
24 (`liq.option_max_slippage`). A run without the cap keeps its block byte
for byte. The bound on a shortfall (`liq.bankrupt_wait`, which the live
presets declare) goes in the same way at version 26
(`RFULL_CONFIG_SCHEMA_BANKRUPT_WAIT`), around version 24; a bound of zero, one
beside no liquidation, and a block inside of version 23, 25 or 26 are refused
(`liq.bankrupt_wait`). Version 25 goes around these, and version 23, the
reserve accounts, around all.

Version 2 (XM3-20c) appends the risk record (as R-M2's version 5) to the
initial config and the leveraged account of the liquidation variants
(its endowment, lots per order, number of orders, first instant and
interval) to the agents group, and the fundamental group records the
run's declared GBM with jumps instead of the scenario's; a version 1
manifest reads as the M2 rule, no liquidation, no fund and no leveraged
account. Version 1 fixes without recording them, so changing one is a new
version: each agent's other parameters (`rfull::agent_params`; under a
market profile its fields replace the pinned sizes, spreads, linear
ladder, mark surface and noise weights, and are recorded), the
endowments of every account, the initial index of 1000, and the listing
templates of the grid (terms and fees, `rfull::grid_listing`). Like the
rest of `xynthex-scenarios`, they are outside the core fingerprint.
Every decoded field is validated (spans within the horizon, an end on
the clock, the calendar before any grid is built, bounded sizes, the
grid listing, the funding engine, the relation record, the fundamental
source) before a constructor of the run sees it.

`xynthex replay` reads the configuration back from these groups and
refuses a block that is not exactly the encoding of the configuration it
decodes to; the constants are checked that way, so they are recorded but
not yet free parameters. It also refuses, before building anything, a
configuration outside fixed bounds (durations of at most ten years,
strikes of at most 10^9), so no decoded value can overflow an instant or
reach a constructor that would fail.

`xynthex-scenarios` is outside the core fingerprint, so a test pins the
hash of the encoded constants of version 2. A change to a constant fails
that test, and the fix is a new config schema version. Not recorded yet,
outside a market profile: the agents' own parameters (quote sizes and
spreads, the arbitrageur's package and deadline), the subscriptions and
the information model. A profile records the makers' sizes and spreads,
the linear ladder, the mark surface and the noise weights (version 12,
above). A
general venue description is the scenario library's work (X-M5).

The core fingerprint deliberately uses the source tree hash rather than a
version number: a change to core semantics without a version bump still
changes the fingerprint. `xynthex-kernels` is part of it: moving the float
kernels out of `xynthex-core` (D3) does not take them out of the replay
identity.

**Lifecycle parameters (X-M3).** The "lifecycle calendar" of the initial
config holds these fields, all part of the manifest hash (DES-ECON 3.6 to
3.11 give the definitions and defaults):

| Field | Default |
|---|---|
| `lifecycle.listing` | `declared` (`grid` for the full set and rolls) |
| `lifecycle.futures_second_weekly` | `true` |
| `calendar.day`, `calendar.anchor_instant`, `calendar.anchor_date` | 86 400 s, `SimTime` 0, 1970-01-01 (the real calendar) |
| `expiry_time_of_day`, `min_listing_lead` | 08:00, 1 h |
| `strikes.count`, `strikes.spacing_bps`, `strikes.spacing_days` | 40; 100, 250, 500; 7, 35 |
| `strikes.refresh_interval` | `calendar.day` |
| `W_list`, with `G_quote` and `r_quote` (quote presence, plan `x-m3.md` 6.1) | 2 s; the other two have no default |

With `grid`, the core builds the set it lists at `t_0` from these fields
and the index at `t_0` (DES-ECON 3.9 centres the strikes on
`F_model(t_0, T)`), so the manifest records the fields and not the set.
The set is taped instead: the 2.7 input at `t_0` carries no specs, and
each listed instrument is a `Listed` output (spec, collar and fee
schedule) before its seed mark. Replay rebuilds the set from the same
fields and inputs, and a different set changes the output hash, which
replay refuses (section 10.3). Instruments listed later by rolls are
`Listed` outputs the same way. R-M2 validates a grid record and refuses
it, since its agents and gate are built for one declared chain; the
first grid scenarios are R-FULL and R-M3 (XM3-18, XM3-20).

**Known upstream wall clock surface (XM2-06b).** The core's dependency
graph builds chrono without its `clock` feature: expiration_date 0.6,
optionstratlib 0.24 and OCOB 0.15 keep their wall clock readers behind an
opt-in `clock` feature, and nothing in the graph enables it. That removes the
exception to "chrono without `clock`" that the owner had accepted for
earlier versions. The **workspace** build (the edges included) enables
none of it either: the one recorded exception, `ironfix-core` (the FIX
edge's engine, XM4-10) depending on chrono with its default features,
ended with IronFix 0.5.3, which builds chrono without them (XM4-13b).
`scripts/lint-selftest.sh` 2c checks the workspace graph and fails on any
crate that turns on chrono's `default` or `clock`. The core never reads a
wall clock: the bans below cover that surface whatever the graph enables. The guarantee that the core never
reaches that code is held three ways:

- **Bans.** The core's `clippy.toml` bans every reader in the graph:
  - chrono `Utc::now`/`today`, `Local::now`/`today` and the `Local` type;
  - expiration_date `get_date*`, `get_days`, `get_years*`, and
    `set_reference_datetime`/`get_reference_datetime`, which are
    thread-local state;
  - optionstratlib-core `Trade::new` and the `utils::time` helpers;
  - orderbook-rs `current_time_millis`, the managers, and every book
    constructor but `with_clock_and_namespace`;
  - OCOB's Greeks, mark, feed, lifecycle, strike generator and symbol
    index types, `calculate_tte_years` and `symbol_hash`;
  - the clock-reading uuid versions.

  The bans stay for the day a dependency brings that surface back.
  `scripts/lint-selftest.sh` (2b) enables the upstream `clock` features in a
  scratch copy and checks that each ban fires in xynthex-core.
- **No `ExpirationDate::Days`.** The core never stores `Days`: an
  expiry enters as a `SimTime` and becomes `ExpirationDate::DateTime`
  only for the one `get_or_create_expiration` call. The core never
  compares, orders or formats an `ExpirationDate`, whose `Ord` between
  `Days` and `DateTime` reads `Utc::now`.
- **No features.** The graph enables no NATS, journal or sequencer
  feature in orderbook-rs or OCOB, no uuid version that reads the clock,
  and no `clock` feature in chrono, expiration_date, option_type,
  optionstratlib-core or OCOB (`lint-selftest` 2c).

The floor `orderbook-rs >= 0.15.2` is checked on the resolved graph (test
`dependency_floor`). Below it, `with_clock_and_namespace` still derives a
discarded namespace from the wall clock (UP-13).

The upstream follow-up UP-15 is closed: `cargo tree -e features -i chrono`
on xynthex-core shows no `clock` (ExpirationDate#39, OptionStratLib#944,
Option-Chain-OrderBook#176).

The target triple is recorded but is not part of compatibility. The core
follows rule 5 (section 2.4), so its outputs do not depend on the platform,
and the cross-architecture job verifies that.

### 10.3 Replay oracle

`xynthex replay <run-dir>`:

1. Decode the manifest. Refuse with a typed error naming the field, the
   recorded value and the running value if any of these hold:
   - `tape_format` or `xenc` is unsupported;
   - the core fingerprint differs from the running binary's;
   - the manifest hash or any frame CRC is wrong.

   A diagnostic flag `--allow-core-drift` runs anyway when only the core
   fingerprint differs. Its report is marked non-conforming and can never
   certify a run. Nothing relaxes an unsupported format or a wrong hash or
   CRC: damaged or undecodable data never runs.
2. Build the core from the initial config.
3. Feed `inputs.xt` in order. Check that seqs are contiguous, that `t`
   never decreases, that the key `(t, class, sub)` never decreases from one input to the next and matches each input kind (section 2.2, rule 7), and
   that scheduled inputs match the schedule derived from config
   (section 7.2). A 2.9 input is checked against the `LiquidationDue`
   output of the 2.8 input of the same `t` instead: present if and only
   if it was emitted, otherwise a typed error. Ingress-origin inputs
   (`SessionOpen`, `SpeedChange`, a stop before the scheduled one, session
   commands and `SessionClose`) are not in the derived schedule and are
   not checked against it; a tape whose manifest says no external
   participants and that has one is a typed error. In a tape whose
   manifest declares a controlled agent, a stop before the scheduled one
   is accepted too: it is the stop of the controller's `end`
   (`docs/design/lockstep.md` 6). The clock mode is information only and
   does not key this check. Lockstep actions are agent arrivals, not
   ingress inputs.
4. Hash the outputs as they are produced. Compare with `output_hash` and
   with each checkpoint in `index.xt`. On divergence, report the first
   divergent window and, if `outputs.xt` exists, the first divergent
   `(seq, sub)` with both records decoded.
5. Agents, the latency model and the fundamental never run during replay.
   Their effects are already in the inputs.

**Re-simulation** (`xynthex resim <manifest>`) runs the scenario from the
manifest: same agents, same seed, same config. It compares both
`input_hash` and `output_hash`. Its compatibility check also requires
equal agent crate versions and checksums, and a run tier that allows the
current platform (section 11).

## 11. The two reproducibility guarantees (vision 4.2)

1. **Tape replay is always exact.** With an equal core fingerprint, any
   input tape replays to the same `output_hash`, on any reference
   platform, under any clock mode. This holds for every run, including
   lockstep and paced runs with external participants. The tape is the
   source of truth for whatever the driver did.
2. **Re-simulation is exact by tier.** From the scenario, the seed and the
   agent versions, a run regenerates the same `input_hash` (and therefore
   the same `output_hash`):
   - on any reference platform when the run tier is `CrossPlatform`;
   - on the same target triple and build when it is `SamePlatform`;
   - never when it is `External`, where the tape is the only path.

   The CLI refuses a re-simulation the tier does not allow, instead of
   producing a silently different run.

## 12. Wall-clock and randomness reads from INV-A and INV-B

Each read listed in the inventories, and how Xynthex handles it:

| Read | Where | Handling |
|---|---|---|
| `MonotonicClock` default on books | OrderBook-rs `clock.rs:52-58` | avoided: `SimBookClock` on every book (section 3.2) |
| `StubClock` advancing per read | OrderBook-rs `clock.rs:75-160` | avoided: not used |
| Leaf `OrderStateTracker::new()` with wall clock, on by default, not reachable by `set_clock` or a public toggle (`BookConfig` is `pub(crate)`) | OCOB `book.rs:136,197,505-518`; OrderBook-rs `order_state.rs:378-380` | resolved by **UP-1** (OCOB 0.14.1): the router turns tracking off (`set_state_tracking(false)`) before any node, and checks every leaf has no tracker |
| Book `set_clock` not reaching an attached tracker | OrderBook-rs `book.rs:1223-1225`, `2621` | linear books: Xynthex attaches no tracker (the field is `Option`, `book.rs:670`); UP-2 for other consumers |
| Default trade-id namespace from wall clock and pid, derived by every constructor, `with_clock_and_namespace` included, then discarded | OrderBook-rs `book.rs:113-136,1141-1232` (0.15.1) | resolved by **UP-13** (orderbook-rs 0.15.2): `with_clock_and_namespace` derives none; the core and OCOB's configured leaves use only it, the other constructors are banned, and the floor is checked (section 10.2) |
| Leaf inner book built with `OrderBook::new` or `with_stp_mode`, then clock and namespace set | OCOB `book.rs:404-406` (0.14.2) | resolved by **UP-14** (OCOB 0.14.3): with clock and root namespace, the leaf uses `with_clock_and_namespace` |
| `TradeEvent.timestamp` in managers | OrderBook-rs `manager.rs:197` | avoided: managers not used |
| NATS batch timestamps and jitter | OrderBook-rs `nats_book_change.rs:831`, `nats_common.rs:623` | avoided: `nats` feature off |
| `SequencerEvent.timestamp_ns` documented as wall clock | OrderBook-rs `sequencer/types.rs:583-585` | avoided: upstream journals not used |
| `nanos_since_epoch` as the envelope default | OCOB `utils.rs:61` | avoided: OCOB sequencer not used |
| `GreeksEngine` throttle, `GreeksUpdate.timestamp_ns`, `calculate_tte_years` | OCOB `greeks_engine.rs:599-613,688-689` | avoided in core; agents take TTE from `SimTime` (ACT/365, ADR 0003) and may call the pure `calculate_greeks` (`:360-368`); UP-4 |
| `MockPriceFeed` thread and `StaticPriceFeed` timestamps | OCOB `index_price_feed.rs:318,410-412,540` | avoided: the index is a core component (DES-ECON) |
| `ExpirationDate::Days` relative expiries | OCOB `src/lib.rs:152-158` | avoided: absolute `DateTime` keys only |
| Symbol expiry 23:59:59 vs lifecycle 08:00 | OCOB `utils.rs:300`; `expiry_cycle.rs:115-129` | avoided: Xynthex lifecycle owns expiry instants (ADR 0002 default 08:00 UTC); OCOB's `ExpiryLifecycleManager` is not run on its own; TTE never comes from the OCOB symbol date |
| Per-node `Uuid::new_v4` (expiration, chain, strike, leaf ids) | OCOB `book.rs:536`, `strike.rs:129,171,196`, `chain.rs:74,106,138`, `expiration.rs:72,104,136` (0.14.2) | resolved by **UP-14** (OCOB 0.14.3): with a root namespace the node ids are `UUIDv5(root, path)`; never output either way |
| chrono `clock` enabled by feature unification; `ExpirationDate` `Ord` between `Days` and `DateTime` and `get_years` read `Utc::now`; thread-local reference datetime | chrono, expiration_date 0.5 (`cmp.rs:82`, `convert.rs:26`, `lib.rs:57-70`), optionstratlib-core (`trade.rs:255`, `utils/time.rs`) | removed from the graph by **UP-15** (section 10.2); still banned, `Days` never stored, never compared |
| `Utc::now()` in `get_years` for `ExpirationDate::DateTime` | OSL dependency `expiration_date` (market-maker-rs.md gap 6) | avoided: agents pass explicit TTE |
| market-maker-rs wall clock and async connector | market-maker-rs.md gaps 5, 6 | avoided: only pure formula modules |
| OSL kernels on `f64` and `statrs` | OSL.md section 7; DES-ECON 8.2 | not in the core: exchange marks and IV use the core `b76` module on `libm` (section 8.5). In agents: tier `SamePlatform` until UP-3 or UP-5 lands |
| OSL walk RNG (`StdRng`) and `rand` stream versions | OSL `traits.rs:17-31`; OptionChain-Simulator.md section 6 | not used for the fundamental: Xynthex `libm` kernel on its own stream (section 8.4); OSL walks are test references only |
| IronFix `SendingTime` and edge timestamps | IronFix.md | edge only; diagnostic side file, never a record (section 7.3) |

## 13. Upstream issues

The "needed by" column is the milestone whose merge needs the issue
released (vision 4.8, "released before merge"). The "fallback" column is
what Xynthex does if the issue is not done in time.

| Id | Repo | Title | Change | Acceptance | Needed by | Fallback |
|---|---|---|---|---|---|---|
| UP-1 | OCOB | Leaf order state tracker follows the leaf clock, and tracking can be disabled | At `book.rs:509`, build the tracker with `OrderStateTracker::with_clock(c)` when `config.clock` is `Some(c)`. Expose `enable_state_tracking` through the hierarchy setters, as `set_clock` is (today `BookConfig` is `pub(crate)`, `book.rs:136`, and the strike manager builds it from defaults, `strike.rs:1392-1398`) | test: with an injected clock, `get_order_history` timestamps equal the clock's values; with tracking disabled, no tracker is installed | M2 | none acceptable under rule 1 |
| UP-2 | OrderBook-rs | `ManualClock`, and `set_clock` reaching the tracker | Add `ManualClock { set, advance }` to `clock.rs`, whose reads do not advance. `OrderBook::set_clock` also replaces the clock of an attached `OrderStateTracker` | proptest: reads never change the value; a tracker on a book follows `set_clock` | not blocking | Xynthex's own `SimBookClock`; no tracker on linear books |
| UP-3 | OptionStratLib | Cross-architecture golden tests for pricing, Greeks and IV | Golden vectors for `big_n`, Black-Scholes and Black-76 prices and Greeks, and the full IV iteration, on x86_64 Linux and aarch64 macOS in CI (OSL.md issue 12) | CI job green on both targets with bit-equal outputs | not blocking: the core no longer uses OSL pricing (section 8.5). Needed only for an agent priced with OSL to be `CrossPlatform` | the M2 cross-arch run uses an option MM priced through the core `b76` module, exposed to agents read-only |
| UP-4 | OCOB | Clock-injected Greeks timestamps and TTE | `calculate_tte_years_at(expiration, now)`; `GreeksEngine` timestamps and throttle from the crate `Clock` (OCOB.md issue 1) | test with `SimBookClock`-style clock | not blocking | agents use explicit TTE |
| UP-5 | OptionStratLib | `libm` backend for `f64` kernels | Feature `libm` routing the `exp`, `ln`, `sqrt` and normal-CDF calls of pricing and simulation kernels through `libm` | the UP-3 golden test passes on both targets with the feature | not blocking (agents and analytics only) | agents use the core `b76` module |
| UP-6 | OCOB | Price-level listener without `nats` | A `BookConfig` hook (exposed like UP-1) to install a `PriceLevelChangedListener` on leaves before `Arc`, which today happens only under `nats` (`book.rs:497`) | test: listener receives level changes on a non-NATS build | not blocking | router reads touched levels (section 8.3); the benchmark measures the cost |
| UP-7 | OptionStratLib or OptionChain-Simulator | Fundamental process stepped by an external driver with an injected RNG | An incremental `next(&mut rng, dt)` for the walk kernels, taking a `RngCore` instead of an internal `StdRng` (OptionChain-Simulator.md issues 1, 3, 7) | golden test: driving the kernel from a Xynthex stream gives a fixed path | not blocking: the M2 design is the Xynthex kernel (section 8.4). Useful later for a shared kernel library | the Xynthex `CrossPlatform` GBM and jump kernel on `libm` and its own stream (adopted) |
| UP-8 | OrderBook-rs | Single-threaded book variant | Feature or type parameter dropping the submit gate and atomics (OrderBook-rs.md issue 8) | benchmark B1 shows the gain | conditional on section 14: filed only if the B1 overhead is a large share of B4 | none |
| UP-9 | IronFix | Injectable clock for `SendingTime`; session-close hook usable for cancel-on-disconnect | IronFix.md issues 1, 2, plus a close notification carrying the session id to the application | test: deterministic `SendingTime` under an injected clock | M4 | Xynthex edge handles close detection |
| UP-10 | OCOB | `*_with_committed` variants of the `_full` add methods | Return the committed `TradeResult` on the error-after-fills path, like OrderBook-rs `SubmitFailure` (`trade.rs:275-296`), instead of sending it only to the listener (`book.rs:1325-1330,1372`) | tests: an IOC remainder and an STP taker cancel after fills return their trades in the error | not blocking | arm/clear/take capture on leaves (section 8.3.1) |
| UP-11 | OrderBook-rs | Report STP-cancelled maker ids | Add the ids of makers cancelled by `CancelMaker` and `CancelBoth` (`matching.rs:1381-1424`) to `TradeResult` (or `MatchResult` in pricelevel) and to `SubmitFailure`, so callers need no state reconciliation | test: `CancelMaker` with two own makers and one foreign maker on one level returns the two own ids | not blocking | reconciliation (section 8.3.3) |
| UP-12 | OCOB | Quantity update wrapper on `OptionOrderBook` | `update_quantity(order_id, qty)` over `OrderUpdate::UpdateQuantity`, with the leaf's status check, keeping queue priority on a size-down (orderbook-rs #203) | test: a size-down keeps the order's queue position | not blocking | the one allowed `inner()` write (section 8.3.2) |
| UP-13 | OrderBook-rs | `with_clock_and_namespace` derives no default namespace | One private constructor taking the resolved namespace; `with_clock_and_namespace` passes the injected one, the other constructors derive the default | tests: the injected-namespace constructor and replay never derive the default namespace; a counting clock reads nothing during construction | M2 (**done**: #316, release 0.15.2) | none acceptable under rule 1 |
| UP-14 | OCOB | Leaves and node ids built without wall clock or entropy reads | With clock and root namespace, a leaf's inner book uses `with_clock_and_namespace`; with a root, node ids are `UUIDv5(root, path)` of an unambiguous path encoding; `clippy.toml` bans the deriving constructors and `Uuid::new_v4` | tests: same root and path give the same ids across hierarchies and recreations; zero clock reads while building; a lint self-test | M2 (release 0.14.3) | none acceptable under rule 1 |
| UP-15 | expiration_date, OptionStratLib, OCOB | chrono without default features; an `ExpirationDate` `Ord` without `Utc::now` | ExpirationDate#39, OptionStratLib#944, Option-Chain-OrderBook#176 | `cargo tree -e features -i chrono` on xynthex-core shows no `clock` | done (section 10.2) | bans stay, no `Days` in the core |

No new issues are needed for the following:

- trade-id namespace (set by Xynthex);
- OCOB market order wrapping (the core uses collar IOC);
- upstream journals and replay (not the system of record);
- `BookManager` iteration (not used);
- the OCOB symbol grammar (the router keys on `InstrumentId`; symbols are
  DES-ECON's).

## 14. Benchmark plan to fix N (vision 8)

**Goal:** fix N, the simulated seconds per wall second in AFAP mode for the
full instrument set (~650 books) with market makers quoting every strike.

**Where and when:**

- BENCH-1 is a code MR after this design merges: a `xynthex-bench` crate on
  the pinned upstream line, using the routing of section 8 and a minimal
  core (no ledger beyond fee accounting).
- An ADR (0007) then fixes N, and vision section 8 is amended. ADR 0018
  (XM6-16) supersedes it after the admission remedy: N = 0.5.

**Reference machines:**

- one x86_64 Linux host;
- one aarch64 macOS host (Apple silicon);
- hardware recorded as OrderBook-rs does in `doc/bench/0.14.0/system-info.md`.

**Method:**

- release profile with the production flags and a pinned toolchain;
- idle machine;
- 5 rounds; report the median with p10 and p90;
- per-op latencies as HDR p50 and p99.

**Workloads:**

| Id | What | Metrics |
|---|---|---|
| B1 | Router plus books: 640 OCOB leaves and 7 linear books, 5 to 20 resting levels per side; add, cancel, replace, IOC cross, collar market. Variants: leaf vs raw orderbook-rs book (wrapper cost); OCOB state tracking on vs off (UP-1 cost); level reads vs listener (UP-6 cost); leaf trade capture armed vs off (UP-10 cost) | ns/op p50, p99 |
| B2 | Scheduler: push and pop with 10^3 to 10^6 pending events (agent timers, GTD deadlines, deliveries) | ns/event |
| B3 | Tape: `xenc` encode, CRC, BLAKE3 and buffered write; outputs persisted vs hash only | ns/record, bytes per input |
| B4 | End-to-end R-FULL: 1 spot, 5 futures, 1 perp, 8 chains x 40 strikes x C/P. Agents: 1 options MM quoting both sides of all 640 series, requoting on a fundamental move beyond a threshold and at least every 1 s; 7 linear MMs; 50 Poisson noise traders; 1 parity arbitrageur. Fundamental step 100 ms. 1 simulated hour after a 5 minute warm-up | sim-s per wall-s, inputs/s, outputs/s, peak RSS, tape bytes per sim-s |
| B5 | End-to-end R-M2: spot, perp, 1 chain, the dated future on that chain's expiry, 1 MM, 1 arbitrageur | same as B4; M2 regression baseline |

R-FULL uses `lifecycle.listing = grid` on the real calendar (DES-ECON
3.7). Its start instant is chosen so that no expiry instant falls in the
warm-up or the measured hour: B4 has no roll and no strike refresh, and
647 books throughout. Rolls are measured by the gate scenario on a
compressed calendar, not by B4.

**R-FULL as built (XM3-18).** `xynthex-scenarios::rfull`, measured by
`--example b4`:

- **Start and span.** 2027-01-04T09:00:00Z, a Monday: the next expiry is
  2027-01-05T08:00, so neither the 5 minute warm-up nor the measured hour
  holds a roll or a refresh, and the configuration is refused if one
  would. The listing at `t_0` is the 647 books of the grid.
- **Noise traders.** 50, each trading every instrument listed at `t_0`
  (the 647 ids, each with equal probability), market orders of 1 to 10
  lots, one order per second on average each (the XM3-14 defaults).
  They are woken exactly at their `next_arrival()`, and the run asserts
  `late == 0`. Their agent ids start at 1001 and the run refuses any
  two agents with one id.
- **Linear makers.** One per linear book, as `LinearMmConfig::per_book(5)`
  gives: spot, perpetual and the futures by rank. A futures maker binds to
  the future of its rank at the initial listing and keeps it until that
  future expires; at the expiry only the maker of the expired future takes
  the replacement listed by the roll, so the ranks of the others do not
  move.
- **Options maker.** On every series, requoting on an index move beyond
  0.2 % and at least every `requote_interval` (1 s). Fills at its price
  floor are counted apart in the report.
- **Arbitrageur.** The parity arbitrageur of XM2-17 on the chain of the
  second future (rule 1 holds for it), built at the first listing.
- **Host rules.** One delivery carries a step's marks and then the
  published index, which is the fundamental the options maker reads; the
  latent process never reaches an agent (section 2.4). Reports, feeds and
  marks keep the R-M2 latencies.
- **Measured.** Simulated seconds per wall second over the measured span
  (the warm-up's share of the wall time is taken by its share of the
  inputs), inputs and outputs per wall second, accepted orders and
  rejections apart, fills, floor fills, late noise orders, tape bytes per
  simulated second (the real tape writer, outputs hashed, journal
  included) and the peak RSS (Linux `VmHWM`; on macOS the run goes under
  `/usr/bin/time -l`).
- **Sweeps** as flags: `--requote-ms`, `--options-mms`, `--feeds` and
  `--latency-agents`. XM3-16b adds the options makers' requote timer
  (armed below the 1 s mark interval), `RFullConfig::requote_refresh`
  (every resting order replaced at each requote) and
  `RFullConfig::ladder` (the resting depth of every maker); XM3-19 wires
  them to flags.

**Measured (XM3-19, XM6-16).** ADR 0007 gave B4 on both reference machines and
fixed N = 0.2 (accepted 2026-11-12); ADR 0018 supersedes it with N = 0.5
(B4 at `7e02fef`: 1.444 on `linux-ref`, 2.882 on the M4). The load N is measured on is the noise traders above: market
orders only, on every one of the 647 instruments listed at `t_0` (the
option series included) with equal probability, 1 to 10 lots, a mean gap
of 1 s per trader (50 orders per simulated second in all).

Sweeps on B4: requote interval (100 ms, 1 s, 5 s), number of options MMs
(1, 2, 4), resting depth, number of feeds (1, 4, 16), and number of agents with per-agent stochastic market data latency (0, 10, 50). Each of those agents has its own feed and replica, so this sweep measures the replica cost.

**Rule for N:** N = 0.5 x the B4 median on the slower reference machine,
rounded down to the 1-2-5 series. The factor 0.5 is headroom for the
ledger, margin and agent growth in M3.

- If B4 is below 1 sim-s per wall-s, the full set cannot run in real time.
  The ADR then records the bottleneck from B1 to B3 and the remedy:
  UP-8, a cheaper replica scheme, or fewer strikes per chain.
- After M3, B4 runs nightly. A drop of more than 20% against the ADR value
  fails the job.

**Estimate, not a measurement (to be replaced by B4):**

1. The orderbook-rs medians are 667 ns for `add_only` and 848 ns for
   `cancel_only` (`doc/bench/0.14.0/compare-summary.md:7-18`), so a
   cancel-and-add replace costs about 1.5 us. These are the 0.14.0
   candidate figures, not figures for the pinned `54df8eb`, which is after
   0.15.0 and changes `src/` in 8 files (OrderBook-rs.md). B1 remeasures at
   the pin before anything depends on them.
2. An options MM requoting both sides of 640 series on every 100 ms
   fundamental step makes 12,800 replaces per simulated second. That is
   about 19 ms of book work.
3. The book side therefore caps out near 50 sim-s per wall-s, before
   agent pricing, scheduling, replicas and tape.
4. With requotes every 1 s, the book share falls by 10x and pricing
   dominates. Pricing is unmeasured here.

A plausible N lies between 5 and 50; B4 decides.

## 15. Pieces copied from fauxchange (ADR 0001)

| Piece | Source (`ab0eb51`) | Use in Xynthex |
|---|---|---|
| FNV-1a key fold and `SplitMix64` keyed sub-streams | `src/rng.rs` | stream seed derivation (section 6.1); `ln` swapped for `libm` |
| Write-ahead turn protocol: command, execute, paired outcome | `src/exchange/actor.rs:21-44` | dispatch loop (section 2.3), pattern only |
| `RunManifest` with pinned versions and typed version reject | `src/simulation/manifest.rs:200-260` | manifest (section 10.2), pattern only. Xynthex is stricter: equal core fingerprint, not fauxchange's MAJOR.MINOR rule |

Each copy carries a header comment naming the fauxchange commit. fauxchange
is MIT (`Cargo.toml:7`). It is never a dependency.

## 16. Vision section 4 mapped to components (M1 exit criterion)

| Principle | Component | Section |
|---|---|---|
| 4.1 single sequencer, no wall clock, seeded streams, no unordered iteration, inputs recorded | scheduler and dispatch loop; `SimBookClock`; RNG streams; core rules and lints | 2, 3, 6, 9 |
| 4.2 two reproducibility guarantees | tape, manifest, replay oracle, re-simulation by tier | 10, 11 |
| 4.3 clock modes | driver clock modes | 4 |
| 4.4 agents in process, protocols at the edge | agent API; ingress | 5, 7.3 |
| 4.5 clearing and ledger | core component on fill and schedule inputs (DES-ECON) | 8.4 |
| 4.6 reference prices | class 2 sub-steps 2.1 to 2.4 (DES-ECON); core `b76` | 2.2, 8.4, 8.5 |
| 4.7 microstructure and lifecycle | latency model (driver); fees, tick, lot, STP (books); rate limits (core admission); lifecycle (sub-steps 2.6, 2.7) | 5.3, 8.3, 8.4 |
| 4.8 dependencies | manifest dependency set and core fingerprint; upstream issues with "needed by" | 10.2, 13 |

## 17. Review decisions

Round 2 applies REVIEWER's review of `5d1f215` and the coordinator's
decisions on it.

1. **One same-instant table.** Section 2.2 is authoritative, and DES-ECON
   section 14 refers to it.
   - Settlement (2.6) runs after the last fixing (2.2).
   - The order is funding (2.5), then settlement, then listings (2.7), then
     collateral views (2.8). (Note of 2026-11-10: liquidation, 2.9, now
     follows the views; ADR 0014.)
2. **Fundamental before sampling.** The fundamental is class 1 and sampling
   is class 2, so `I_t = S_t` at the sample instant. Books still change
   only in class 3 and, for expiring instruments, in sub-step 2.6. (That
   is the M2 rule. Note of 2026-11-10: from X-M3, sub-step 2.9 also
   changes books; section 2.2, rule 2, ADR 0014.)
3. **Exchange marks and IV.** They use the core `b76` module on `libm`
   (section 8.5). In v1 the core computes marks only; IV comes in M3. OptionStratLib pricing runs only in agents and analytics.
   The fundamental uses the Xynthex `libm` kernel (section 8.4).
4. **Same-instant order never runs backwards.** Arrivals carry at least
   1 ns of total latency, and ingress admits at `t_last + 1 ns` or later
   (section 2.2, rule 7). Replay checks that `(t, class, sub)` never
   decreases.
5. **Units.** Every scheduled instant is a whole ms, and `tau` is defined
   once, from ns (section 3.1).
6. **L2 touched levels.** The set covers replace (old and new price),
   cancels, mass cancel, `SessionClose`, eviction, expiry halt and STP
   (section 8.3).
7. **Benchmark figures.** The estimate's figures are labelled as 0.14.0
   figures; B1 remeasures at `54df8eb` (section 14).
8. **`libm` pin.** Its exact version is in the manifest and in the core
   fingerprint (sections 8.5, 10.2).

Round 4 applies REVIEWER-2's first finding (coordinator msg 43069):

9. **Errors after fills.** The core records the committed trades exactly
   once (section 8.3.1):
   - linear books submit through `*_with_committed`;
   - option leaves use the arm, clear and take trade capture under the
     single writer.
   UP-10 asks OCOB for `*_with_committed` variants. A prefix and dedup
   property test is section 9, item 9.
10. **Ingress before pop.** The dispatch loop drains ingress and peeks
    before it pops (section 2.3), so an external order admitted at an
    earlier simulated time is never overtaken.

Round 5 applies REVIEWER-2's verdict on `796b3ec` (coordinator msg 43078):

11. **Replicas per feed.** A replica is shared only when the delivery
    sequence is identical. Agents share it only through an explicit feed
    with one latency stream and one conflation rule. Stochastic per-agent
    market data latency means a separate feed and replica (sections 5.3,
    5.5, 6.2).
12. **STP maker cancels.** These are found by reconciling the account's
    reachable opposite-side orders before and after the call (section
    8.3.3). Tests are in section 9, item 10; UP-11 is the optional API.
13. **Seed mark at listing.** Added as section 2.2, rule 8; DES-ECON 14
    states the same.

Round 6 applies REVIEWER's round 4 items and the C1 to C3 details
(coordinator msgs 43084, 43087):

14. **Replace.** A same-price size-down uses the native
    `UpdateQuantity`, keeping queue priority. A price change or a size-up
    is a cancel plus an add with the same `OrderId` on the committed path,
    on both backends (section 8.3.2). The size-down on a leaf is the one
    allowed `inner()` write, until UP-12.
15. **Invariants.** There are no stop or pegged commands, and more than
    one `TradeResult` per call is `Fatal` (section 5.2; detection in
    section 8.3.1). The test for `OrderId` reuse after a cancel is in
    section 9, item 11, with a fallback to a fresh id.
16. **Seed mark.** It is the rule 3 model mark of economics.md 5.1, read
    from no book, with branch `seed`, published in 2.7 before 2.8.
17. **Replica cost.** The B4 sweep covers agents with per-agent stochastic
    market data latency, each with its own feed and replica.

Agreed as proposed in round 1:
- the core fingerprint from the source tree hash;
- L2 deltas from level reads until UP-6;
- collar IOC limits for market orders on option leaves;
- replicas per feed (round 5: shared only when the delivery sequence is
  identical), with `DirectView` only when declared.

X-M3 amendment (XM3-03; COORDINATOR decisions D7 to D9 of
`docs/plan/x-m3.md`, 2026-11-10):

18. **Lifecycle order.** Section 2.2 rule 9: release of expired state at
    the end of 2.6; in 2.7 the new future, the new chain, then refresh
    strikes, each taking the next `InstrumentId`. The 2.7 input carries no
    spec (section 7.2).
19. **Strike generator.** It is Xynthex integer code (DES-ECON 3.9). The
    ban on OCOB's `StrikeGenerator` stays (section 10.2).
20. **Calendar.** A run parameter: the real calendar by default, a
    compressed day for the gate scenario. The lifecycle fields are in the
    manifest (section 10.2), and B4 runs on the real calendar with no roll
    (section 14).

X-M4 amendment (XM4-01; plan decisions D4 to D8 of `docs/plan/x-m4.md`,
closed in `docs/design/gateway.md` section 9):

21. **`SessionOpen` from ingress.** Class 0 at `t_adm`, with no latency
    (D4 (a)). The section 2.2 table keeps its order; the text after it
    and section 7.3 say which ingress kinds are class 0 and which are
    class 3. Section 7.3 no longer says every item "becomes a class 3
    arrival". Lockstep controllers are no longer ingress producers (X-M5
    D1 (a), `docs/design/lockstep.md`).
22. **`t_last` is the queue watermark.** It is the time of the last
    popped event of any class, class 4 included, not the time of the
    last taped input; otherwise an admission after a later class 4
    dispatch would sort below the watermark (sections 2.2 rule 7, 7.3).
23. **Paced map.** Bounds on `k`, `Wait::IngressArrived`, an injected
    wall source, and re-anchoring at the dispatch reading with the old
    map's value, so `t_now` is continuous where it is evaluated (section
    4.3; corrected in item 31).
24. **Wall clock readers.** The pacing component is the only one in the
    driver; edges read it too, and every reading goes to `diag/` only
    (section 4.3).
25. **Session records.** The client fields are named (section 7.3);
    `SessionId` counts accepted opens only (section 7.1).
26. **Ingress full.** The edge rejects; nothing is taped; closes and run
    control use reserved slots and are retried (D5 (a); section 7.3).
27. **Market data connections** are edge state and open no session
    (D6 (a); gateway.md 8.4).
28. **Outbound delivery.** Market data to external clients through
    declared external feeds released by class 4 events; a session's own
    reports at commit (D7; gateway.md 6.2, 6.3; manifest in section 10.2).
29. **Accounts.** External accounts with endowment, fixed inbound latency,
    session limit and cancel-on-disconnect default in the manifest;
    credentials outside it (D8 (a); section 10.2).
30. **`diag/` and replay.** The `diag/` files are named (section 10.1);
    replay exempts ingress-origin inputs from the schedule check and
    refuses them in a run without external participants (section 10.3);
    live AFAP has no ingress; replay reads ingress inputs from the tape and
    normally runs AFAP (section 4.1, as corrected by item 35).

Review of !88 (at `000e1ae`, team lead decisions of
2026-11-12):

31. **Re-anchor under lag (B1).** Anchoring at the ideal instant of the
    change's `t` moved `t_now` back under lag. The anchor is the
    dispatch reading with the old map's value, and session admission
    has a `t_prev` floor (sections 4.3, 7.3).
32. **Reconnect (B2).** The gateway registry limits open, closing and
    pending sessions per account before a logon reaches ingress; the
    core's `SessionLimit` stays as a backstop (gateway.md 5.2).
33. **Ingress is a run property (B3).** Tier `External` and
    `external_participants` follow from an ingress queue, not from
    declared accounts (section 10.2; gateway.md 3.5).
34. **Control under lag (M2).** Operator stop and speed change are
    admitted at `t_last + 1 ns`; an admitted item is either taped and
    applied or untaped (section 7.3; gateway.md 4.3).
35. **Residue.** Replay mode wording (section 4.1), external feed
    releases in class 4 (sections 2.2, 5.5), no `Completed` end with an
    ingress queue (section 2.3).
36. **Cancel across sessions of one account (R1 of the !88 re-review).**
    A session may cancel by `OrderId` any resting order of its account;
    the cancel report goes to the requesting session, and outputs on
    orders of a closed session go to the account's live sessions and the
    hub's store (section 5.2; gateway.md 5.4, 6.3). The code comment on
    `CancelOrder` (`only the owner of an order may cancel it`) is updated
    by XM4-07b.
37. **Admission under lag (XM8-BE1, issue #7).** A session item is
    admitted at `max((t_now > t_head ? t_head - 1 ns : t_now), t_last +
    1 ns, t_prev)`, with `t_head` the time of the queue's next event, read
    once per drain (section 7.3; gateway.md 4.2). Under lag it is
    dispatched before the backlog instead of after it; on time
    (`t_now <= t_head`) the rule is the old one, so an on time run keeps
    its hashes. The admitted `t` is taped, so replay is unchanged.
