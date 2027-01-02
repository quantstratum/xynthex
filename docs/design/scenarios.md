# Scenario library (DES-SCEN)

Status: proposed (X-M5, design slice XM5-04). Pending consensus of the
reviewers the owner names (`docs/plan/x-m5.md` section 3). Closes
decision D10 of the X-M5 plan.

Inputs: `docs/plan/x-m5.md` (row XM5-04, D10, sections 6 and 6.2),
vision section 6, `docs/design/core-sequencer.md` (CORE) sections 6.2,
7.1, 8.4, 9 and 10.2, `docs/design/economics.md` (ECON) sections 4, 9
and 15, ADR 0002, 0006, 0009 and 0014,
`crates/xynthex-kernels/src/fundamental.rs` and the R-FULL presets of
`crates/xynthex-scenarios/src/rfull.rs` (`RFullConfig`).

## 1. Decision D10

D10 is closed with option (c):

- **Goldens use declared scheduled regime changes.** Every library
  golden drives its event by a schedule that is part of the scenario
  configuration: a fundamental regime (section 3), a scheduled jump, or
  an agent window (section 4). The event occurs in every run of the
  scenario, whatever the seed; the seed changes only the noise around
  it. The schedule is recorded twice: in the canonical configuration,
  so it enters the scenario hash, and through its effects, which are
  ordinary core inputs on the tape (fundamental updates of class 1 and
  agent commands of class 3), so replay never re-derives it (CORE 7.2).
- **Stochastic regimes are a second form of every scenario.** The same
  mechanism with its timing or its state drawn from a stream: the
  fundamental's regime chain from the `FUNDAMENTAL` domain, the agent
  windows from the `SCENARIO` domain (CORE 6.2; section 5). The
  stochastic form is for research runs and for training; it is never a
  golden, and its occurrence condition is evaluated and reported, not
  gated.

Why not (a) alone: a library made only of fixed schedules teaches an
agent the calendar of the shock. Why not (b) alone: a seed in which the
shock does not happen would make a golden vacuous (plan section 6.2).

## 2. Common base

Every library scenario is a variant of R-M3 (`RFullConfig::rm3`), the
X-M3 gate scenario: the full listing on the declared compressed
calendar, so expiries, rolls and funding all fall inside a few seconds
of simulated time. What every scenario shares:

| Field | Value | Source |
|---|---|---|
| Base preset | `RFullConfig::rm3_days(seed, 2)` | `rfull.rs` |
| Calendar | a day lasts `RM3_DAY` = 9 s; expiries at 3 s into a day; listing lead 2 s | ECON 3.7; R-M3 |
| Start `t_0` | the R-M3 start, 2027-03-23 compressed day 0 | R-M3 |
| Measured span | 18 s (two compressed days), no warm-up | this document |
| Fundamental step | 100 ms | B4 |
| Fundamental base | `s0` 1000, `mu` 0, `sigma` 0.8, `jump_rate` 50, `jump_mean` 0, `jump_std` 0.01 | `fundamental_params`, B4 |
| Index | `index.source = fundamental`, `index_interval` 1 s | ECON 4 |
| Funding | `H` = 3 s (8 compressed hours), premium sample every 1 s, `c_1` 0.05 %, `cap` 0.75 % | ECON 15; R-M3 |
| TWAP window | 2 s | ECON 7; R-M3 |
| Strikes | the default grid, refreshed once per compressed day; spacing 10 USDC up to 7 days | ECON 3.9 |
| Margin | `xynthex-m2/1`, liquidation off unless the scenario says otherwise (the `serve` presets turn it on, ADR 0014 section 4.2) | ECON 11.2; ADR 0014 |
| Agents | R-M3's: one options maker (requote at least every 5 s), the linear makers, 10 noise traders, the relation arbitrageur at `tau = 0` | R-M3 |
| Fundamental mode | exogenous, recorded in the manifest | ADR 0006; CORE 8.4 |
| Run tier | `CrossPlatform` | CORE 5.6; plan section 6 item 3 |
| End | `measured` 18 s (group 4) rules the end, `t_0 + 18 s`; the run group's stop is that instant; the expected end reason is `Completed` | CORE 10.2; section 6 |
| Golden check | on every MR, both CI targets, as the R-M3 short run of `make ci` | CORE 9 items 2 to 4 |

Instants below are offsets from `t_0`. Every scheduled instant is a
whole multiple of the fundamental step, which the configuration
validation checks; a misaligned instant is a typed refusal before the
run.

No scenario is `SamePlatform`. Every agent is from `xynthex-agents` and
`CrossPlatform`, and every new mechanism is in `xynthex-kernels` on
`libm` or in exact `Decimal`.

## 3. The fundamental regimes (kernel change, XM5-10)

### 3.1 What the kernel gains

`GbmJump` (`fundamental.rs`) has a constant `sigma` and a constant jump
law. XM5-10 adds four things to `xynthex-kernels::fundamental`:

1. **Scheduled regime.** A list of `(step, Regime)` pairs, strictly
   ascending by step index. `Regime` holds `sigma`, `jump_rate`,
   `jump_mean`, `jump_std` and an optional `pull`. From the step whose
   index is `step` on, the process uses that regime's values; `mu` and
   the state never change. Step `n` is the step that ends at
   `t_0 + n * step_ms`, with `n` from 1.
2. **Scheduled jump.** A list of `(step, log_jump)` pairs. `log_jump` is
   a `Decimal` with at most 9 decimals, added to the log return of that
   step. It draws nothing.
3. **Pull.** `pull = (target, strength)`: `target > 0` is a price,
   `strength` in `[0, 1]` the share of the log distance to the target
   closed in one step. The step adds
   `strength * (libm::log(target) - libm::log(S))` to its log return.
   It draws nothing.
4. **Stochastic regime chain** (section 5.1). A finite set of regimes
   and a transition table, drawn from its own stream.

The step becomes, with `r` the regime in force at step `n`:

```text
log_return = drift(r) + diffusion(r) * Z
           + sum of the Poisson jumps of r      (as today)
           + scheduled log jump of step n       (0 if none)
           + pull(r)                            (0 if none)
S' = S * exp(log_return)
```

`drift(r)` and `diffusion(r)` are the expressions of today's
constructor, evaluated once per regime when the process is built, never
per step.

### 3.2 Every existing golden hash stays unchanged

`xynthex-kernels` is in the core fingerprint (CORE 10.2). XM5-10 lands
the kernel change in one early MR, before any library scenario, and
that MR leaves every existing input and output hash unchanged. The
rules that make it so:

- **The constructor stays.** `GbmJump::new(params, step_ms, run_seed,
  process)` keeps its signature and its results. The new entry point is
  `GbmJump::with_regimes(params, regimes, step_ms, run_seed, process)`;
  `new` calls it with an empty `Regimes`.
- **No new draw on the base stream.** The base stream
  `(FUNDAMENTAL, process, 0)` keeps its draw order: `Z`, then the
  Poisson gaps and jump normals of the regime in force. A scheduled
  jump and a pull draw nothing. The regime chain draws only from its
  own stream `(FUNDAMENTAL, process, 1)` (section 5.1).
- **Same arithmetic.** With an empty `Regimes`, the step evaluates the
  same `f64` expressions in the same order as today: the scheduled jump
  and the pull terms are skipped, not added as `+ 0.0`, so the bits of
  `log_return` are those of today's code.
- **No new config field in existing blocks.** The regimes live in the
  library scenario block (section 6). The R-M2 and R-FULL configuration
  blocks and `CONFIG_SCHEMA` do not change in the kernel MR.
- **Tests in the same MR.** (a) For 10^5 steps on 8 seeds, with and
  without jumps, `with_regimes` with an empty `Regimes`, and with one
  regime at step 1 equal to the base parameters, publishes the same
  series as `new`, bit for bit. (b) Every golden in CI (R-M2 short,
  R-FULL short, R-M3 short and the liquidation variants) keeps its
  stored input and output hash on both targets. (c) Known-answer
  vectors for a scheduled jump, a regime switch and a pull, on both
  targets (CORE 2.4 rule 5).

The core fingerprint changes with the source tree, as with any kernel
MR. The goldens are recorded live in the test and never replayed from a
stored tape across commits (CORE 10.2, "Reading an X-M2 manifest"), so
a fingerprint change does not fail them.

XM5-11 needs the pull (expiry pinning), so it depends on this MR.

### 3.3 Validation

`with_regimes` refuses, with `InvalidParam`: a regime or a jump at step
0; steps not strictly ascending; more than 64 entries in either list; a
regime that fails today's checks (`sigma >= 0`, `jump_rate >= 0`,
`jump_std >= 0`, at most 1000 expected jumps per step); a pull with
`target <= 0` or `strength` outside `[0, 1]`; a `log_jump` outside
`[-2, 2]`.

## 4. Agent windows (scenario agents, XM5-11)

An agent window is a declared interval `[from, to)` during which a
named behaviour of a named agent is on. It lives in the agents group of
the manifest (CORE 10.2), in the agent's parameters, never in the core.
The effects are the agent's commands, taped as class 3 inputs. Two
behaviours are needed:

| Behaviour | Agent | Effect while on |
|---|---|---|
| `focus` | every noise trader | the flow of `NoiseFocus` (`rfull.rs`): every arrival on its instrument, with its buy share and size |
| `withdraw` | a maker | at `from` it cancels every resting order and stops quoting; at `to` it quotes again at its next requote |

**The host wakes the agent at `from` and `to`.** An agent acts only
when it is woken: a noise trader at its own arrivals, a maker at marks
and reports. Neither would act at exactly `from` or `to`. XM5-10 and
XM5-11 therefore require the host (the driver's agent loop) to wake the
agent at `from` and at `to` with a host timer scheduled from the
declared window. The wake is a host event, not a core input; what the
agent sends from it is taped as class 3 inputs like any other command.
A `withdraw` window cancels at the `from` wake; a `focus` window
applies to the arrivals in `[from, to)`.

Both behaviours are deterministic given the agent's own stream; neither
adds a draw outside the window, so the agent's draws before `from`
equal those of the same agent without the window (CORE 9 item 7
extended to time).

**The focus beyond the near future.** Today `NoiseFocus` must name the
near future (`rfull.rs:685-690`), and its `maker_skew` and
`maker_limit` replace those of the future rank 0 maker only
(`rfull.rs:1061-1066`). XM5-11 generalises both: the focus names any
linear book, and the skew and limit apply to the maker of that book
(the perpetual's, for the funding squeeze). The relation variant of
R-M3 keeps its manifest bytes and hashes. The skew and limit are maker
parameters: they hold for the whole run, not only the window, as in
`rm3_relations` today; the window gates the noise flow only.

**As implemented (XM5-11).** A window is `AgentWindow { agent, from,
to, behaviour }` (`crates/xynthex-scenarios/src/library.rs`), with `from`
and `to` offsets from `t_0` (the run's start, as the occurrence
instants), inside `warm_up + measured`. Validation refuses more than 4096 windows,
an empty window or one ending past `warm_up + measured` from `t_0`, windows not ascending by
agent id then `from` or touching the agent's next window (a window
ending where the next starts is refused, here and in
`NoiseTrader::with_focus`), `focus` on
anything but a noise trader of a run with `noise_focus` set, and
`withdraw` on anything but a linear or an options maker. At `Start` the
R-FULL host pushes one timer (`Delivery::Window`) at each `from` and
`to`. A maker's wake sends `LmmEvent::Withdraw` or `OmmEvent::Withdraw`
to `MarketMaker::withdraw`: on, it cancels every resting order it can
cancel and targets no level until it returns; an order pending or with
a change in flight is cancelled at its answer (accepted, replaced, or a
replace or cancel refused), since the options maker may not requote
inside a window shorter than its interval;
off, it quotes at its next requote. A noise trader's wake sends nothing:
`NoiseTrader::with_focus` gives each arrival due in a window the focus
terms (instrument, side, size), with the same draws in number and order.
With focus windows the focus holds in them only; without, for the whole
run as in the relation variant. The focus names any linear book of the
listing at the start (spot 0, futures 1 to 5, perpetual 6), and the
skew and limit go to the maker of that book.

## 5. Stochastic form

### 5.1 Fundamental regime chain

A chain of up to 4 regimes (section 3.1), a start regime, and a
transition table in parts per million per step. At the start of each
step, before the base stream's draws, one uniform from the stream
`(FUNDAMENTAL, process, 1)` picks the next regime by the cumulative row
of the current one, in regime order. Each row sums to 1,000,000; the
configuration is refused otherwise. A chain and a schedule are
exclusive in one process.

### 5.2 Agent window timing

For an agent window with `from` drawn: one uniform from the stream
`(SCENARIO, 0, w)`, where `w` is the window's declared index, picks
`from` uniformly among the step-aligned instants of a declared range;
`to - from` stays fixed. The draw happens at configuration time, and
the drawn `from` is written to the manifest next to its range.

### 5.3 What the stochastic form is not

It is never a golden, never in the gate of plan section 6 item 3, and
its occurrence condition is evaluated and reported in the results file,
not gated. Its runs are still deterministic: the same seed gives the
same tape (CORE 9 item 4).

## 6. Canonical configuration and scenario hash

### 6.1 The scenario hash of any scenario

One form serves every scenario: R-M2, R-M3, the environment scenario
`E` and the five of section 7. The scenario hash is BLAKE3 over the
ASCII bytes `xynthex-scenario/1`, one 0 byte, then the canonical
scenario bytes of the manifest:

1. the simulated start instant and the stop condition, as the run group
   encodes them (CORE 10.2);
2. every configuration block of the manifest, in ascending schema id,
   each as it stands in `manifest.xm` (schema id, version and body), but
   the occurrence block (section 6.2).

Nothing else of the run group enters: not the seed, not the `RunId`,
not the clock mode or the speed factor. For R-M2 the blocks are groups
1, 2 and 3 (`run_files.rs:229-234`). For R-FULL, R-M3 and every library
scenario they are groups 4, 5 and 6, the R-FULL initial config, agents
and fundamental (`run_files.rs:2257-2263`); a library scenario adds the
block of 6.2. `E` adds the blocks XM5-06 writes for it.

The seed and the stop are in the run group (`run_files.rs:257`,
`905-917`), not in the blocks. In the R-FULL family `measured` in group
4 rules the end: the end is `start + warm_up + measured`, and the run
group's stop is checked equal to it (`run_files.rs:2829-2833`). In R-M2
the run group's stop is the end (`run_files.rs:1462`). Item 1 makes the
hash cover the end in both.

`role`, `training_ref` and `policy_hash` are fields of the Agents group
(`docs/design/registry.md` 2.3, DES-REG; CORE 10.2), not a block of
their own, and the scenario hash leaves them out of that group's bytes.
So the baseline, control and trained runs of one seed share the hash,
and so the `RunId`.

Coordinator decision: the controlled agent ids of the manifest's
lockstep group (`docs/design/lockstep.md` section 8, DES-LOCK) enter the
scenario hash, in ascending `AgentId` order. A controlled run and an
in-process run of one configuration never share a `RunId`. A run with no
lockstep group hashes differently from any run with one, even one whose
set of controlled agents is empty. `max_commands` does not enter the
hash: it is a run limit, not part of the scenario.

**`RunId`** (CORE 7.1; DES-REG 2.1): UUIDv5 under the Xynthex root
namespace, over the 32 bytes of the scenario hash followed by the run
seed as 8 bytes little endian. A lockstep episode is one run with its
own seed and so its own `RunId` (`docs/design/lockstep.md`, DES-LOCK).
Two runs of one scenario and seed, live or re-simulated, have the same
`RunId`. The value of the root namespace UUID is assigned to XM5-06,
which publishes it with a known answer vector (a scenario hash, a seed
and the resulting `RunId`) checked on both CI targets.

The hash is a function of the manifest alone, as DES-REG section 8
requires of `add` and `verify --gate`.

**As implemented (XM5-06).** `crates/xynthex-tape/src/identity.rs`. The
root namespace is `03c01891-d7b3-41aa-bc1d-f74289b539c3`. Known answer
vector: the scenario hash `00 01 02 .. 1f` (the 32 bytes 0 to 31) with
seed 7 gives the `RunId` `628c1552-0efe-5ec6-87f0-b4db27de42bd`
(`crates/xynthex-tape/tests/identity.rs`, checked on both CI targets).
The canonical bytes are `xenc`: the start and the stop as the run group
encodes them; the controlled ids as an `Option` of an ascending sequence
of `u32`, `None` when the run has no lockstep group; the number of blocks
as a `u32`; then each block as `manifest.xm` encodes it. Every part is
self delimiting (fixed size, tagged or length prefixed) and the block list
carries its count, so the bytes are injective (no lockstep group reads as
one more block). Two blocks with one
schema id are refused, and so is one of the three fixed blocks with schema
id 7 or 8. The blocks of 6.2 (schema ids 7 and 8) are the manifest's
library extension (XM5-10, below); the hash reads them from there and
drops the occurrence block. The
`ExecutionId` is a random UUID (version 4) the `serve` driver writes to
the first line of both `diag/` files; no hashed file holds it.

### 6.2 The library scenario block

A library scenario writes one more configuration block, of kind
`scenario`, version 1, with schema id 7 (assigned by XM5-06), on top of the
typed blocks of XM3-01:

| Field | Content |
|---|---|
| `name` | the scenario name of section 7 (`jump-crash`, `vol-spike`, `funding-squeeze`, `expiry-pinning`, `liquidity-withdrawal`) |
| `version` | `u16`, raised when any field below changes meaning |
| `fundamental` | the schedule of section 3 or the chain of section 5.1 |
| `agents` | the agent windows of section 4, ascending by agent id then `from` |
| `tier` | the declared run tier |

The base is not repeated in it: it is groups 4, 5 and 6 themselves.

The occurrence condition is recorded in the manifest in its own block,
schema id 8 (assigned by XM5-06), and is not part of the canonical bytes: changing a threshold does not
change what runs.

**As implemented (XM5-10).** The two blocks are a trailing extension of
`manifest.xm` (`xynthex_tape::manifest::Library`), after the lockstep
extension; a manifest with the library extension and no lockstep group
writes that extension empty (two zero bytes), and a manifest with neither
keeps its exact bytes. The R-FULL blocks of a library scenario carry
version 6 (`RFULL_CONFIG_SCHEMA_LIBRARY`, version 4's layout), written
only for a library scenario, so every other manifest and `CONFIG_SCHEMA`
in the core fingerprint are unchanged, as with the external feeds version
5; a version 6 manifest without the extension, or another version with
it, is refused. A library scenario refuses external feeds: versions 5 and 6
do not compose. The occurrence thresholds are bounded at validation (step
ranges with `2 <= from <= to` inside the run, instants inside the measured
span, `max_ratio` in `(0, 1]`, `min_ratio` in `[1, 10000]`), and the check
uses checked arithmetic. The scenario block (version 1) is `name`, `version`, the
regime schedule, the scheduled jumps, the optional chain, the agent
windows (an empty list until XM5-11 defines them under block version 2)
and `tier`. The occurrence block (version 1) is a kind tag and the
thresholds of 7.1 or 7.2. Code: `crates/xynthex-scenarios/src/library.rs`
(presets `RFullConfig::jump_crash` and `RFullConfig::vol_spike`, and
`library::check`, which reads the condition from `outputs.xt`, timing
each output by its input in `inputs.xt`); goldens in
`crates/xynthex-scenarios/tests/library.rs`, run by `make ci` on both CI
targets. Neither XM5-10 scenario has an agent window, so the host wake at
`from` and `to` (section 4) lands with XM5-11, the first slice with a
window.

**As implemented (XM8-26).** A run may also carry a market profile
(`RFullConfig::market`; the `serve` presets `seconds` and `short` set
`MarketProfile::ACTIVE`, ADR 0035, and `MarketProfile::LAYERED` before it): the makers' sizes and spreads, the linear
ladder, the `fundamental` mark surface and the noise traders' weights of
the linear books. It is recorded in the fundamental block at version 12,
which composes with every base, a library scenario's included, as
version 7 does (`docs/design/core-sequencer.md`, R-FULL groups). No
library scenario sets one.

**As implemented (maker roster).** A profile may add a roster of linear
makers (`MarketProfile::linear_makers`, at most eight on a book beside its
base maker): each is its own agent and account (ids from 10,001, eight to
a book: the spot book, the perpetual, then the futures by rank) with its
own levels, step, size, size growth by level, half spread, skew, inventory
limit (up to 1,000,000 lots, its account endowed with the limit's notional
on top of every agent's cash), requote threshold and refill delay.
`MarketProfile::LIQUID` has none (one maker a book, as XM8-26 shipped);
`MarketProfile::LAYERED`, the profile of the execution environment (ADR 0030),
and `MarketProfile::ACTIVE`, the `serve` presets' (ADR 0035), have three on the
spot book and on each future and six on the perpetual. Three behaviours
come with a roster, all off without one, so no other run moves:

- **Refill.** A maker whose order is filled requotes its ladder a refill
  delay after the fill report (a host timer, one armed at a time, so one
  refill answers every fill up to it), around the mark of its last
  requote and at the skew of its new position. Without a roster a filled
  level rests again at the next mark.
- **Requote threshold.** A maker keeps its quotes around the mark of its
  last requote until a mark is at least its threshold away (below its
  half spread, so a quote left behind by a maker without inventory never
  crosses the mark): a ladder of 100 levels is not replaced every
  second.
- **Two passes.** At a mark every maker of a book first moves the side
  that leads (the asks when its quotes rise) and then every maker the
  other side, so no maker's new quote trades with another's stale one.
  Makers still trade with each other when their inventory skews cross.

A roster is recorded in the fundamental block at version 15 (version 14's
bytes followed by the roster and the taker population below, either
empty when the run has none), needs the funding grid of the `serve`
presets and is refused in a continuous run. It is not part of the soft
continuity identity: a run continues the carry of one with another
roster.

**As implemented (feat/takers).** A run may also carry a taker
population (`RFullConfig::takers`, `crates/xynthex-scenarios/src/takers.rs`;
the `serve` presets `seconds` and `short` set `TakerProfile::active`, which is
`TakerProfile::live` with the large orders and the arbitrageurs of ADR 0035):
noise traders each with its own config (in place of `noise_traders`
identical ones), momentum and mean reverting takers
(`xynthex_agents::signal_taker`) reading the perpetual's mark or the
index each second, limit order takers (`xynthex_agents::limit_taker`)
with GTC orders cancelled at a timeout, and parity and relation
arbitrageurs, each on its own feed with its own order and report
latency. It needs a run that rolls in the run with a market profile, and
is recorded in the fundamental block at version 15 with the roster of
makers above (`RFULL_CONFIG_SCHEMA_MARKET_POPULATION`: one version for a
roster, a taker population or both). Agent ids: signal takers from 4,001,
limit takers from 4,101, the population's parity arbitrageurs from 4,201
and its relation arbitrageurs from 4,301 (each kind at most 100); 3,001
to 4,000 are left free, and the extra makers of a roster are 10,001 to
10,056. Like the roster, the population is not part of the soft
continuity identity, and its accounts are internal: never carried.

**As implemented (feat/volume-activity).** The population may carry a
market activity (`TakerProfile::activity`,
`crates/xynthex-scenarios/src/activity.rs`; `TakerProfile::live` sets
`ActivitySpec::live`), so the traded volume varies over time instead of
averaging out to a near constant per bar: one factor, about 1 on
average, scales the order rate of every Poisson taker (the noise traders
and the limit order takers; the signal takers and the arbitrageurs react
to the market as before). At each wakeup the host reads the factor and
the taker draws its next gap as before, scaled by the inverse of the
factor (`NoiseTrader::set_rate`, `LimitTaker::set_rate`), so the draws
are the same in number and order. The factor
(`xynthex_kernels::activity::Activity`, on `libm`) is the product of:

- a regime: `exp(x - sd^2 / 2)` with `x` an Ornstein-Uhlenbeck process
  in log space, stepped every second by its exact discretisation, half
  life 10 minutes, stationary standard deviation 0.55, started at a
  stationary draw; mean 1, about 0.3 to 2.5 for 95 % of the time;
- a season by UTC hour, linear between 24 hourly values of mean 1: 0.76
  at 03:00 and 04:00, 1.25 at 08:00 (the settlement), 1.2 at 14:00 and
  1.15 at 20:00;
- a Hawkes like excitation `1 + e`, `e` decaying with a 60 s half life
  and capped at 3: an index move of more than 3.5 bp in one index step
  adds 2 for each 3.5 bp beyond it, and an input that trades at least 25
  lots of the perpetual or 450 lots of spot adds 0.15 for each such size
  over the factor at that instant (so a busy regime does not excite
  itself without bound), each trigger at most 1.5;

over a normaliser, the mean of `1 + e` measured on the live population,
and held in `[0.15, 6]`. The process draws on its own stream (domain
`SCENARIO`, owner 0, index 1): one standard normal at the start and one
per second of the grid up to the instant read, whatever the instants
read, and the excitation reads only the run's outputs, so a
re-simulation gives the same inputs; replays read the tape. A profile
with an activity is recorded in the fundamental block at version 16
(`RFULL_CONFIG_SCHEMA_MARKET_ACTIVITY`: version 15's bytes followed by
the activity record); a profile without one keeps version 15 byte for
byte. The activity is not part of the soft continuity identity.

**As implemented (feat/arb-packages).** Until 1.2.20 no arbitrageur of
the population ever started a package in production. The relation
arbitrageurs refused every cash and carry and perpetual basis of a
package that is not a whole XYZ: arbitrage-rs counts a package in whole
contracts, and spot's contract (1 XYZ) trades in lots of 0.001 XYZ. They
read the best level of each book alone, which holds fewer lots than most
packages (`InsufficientLiquidity`), and evaluated the perpetual only
after the first funding record, which one 20 minute run in 24 sees. Past
those, the market is quoted around consistent marks: in 20 minute runs
of 16 seeds the best gross edge of a calendar, a perpetual basis or a
cash and carry was about 4 to 8 bp, a parity's negative, and two taker
legs at 5 bp cost 10 bp. The population may carry the arbitrage desks'
terms (`TakerProfile::arbitrage`, an `ArbitrageSpec`;
`TakerProfile::live` sets a 1 bp tier). With them:

- every parity and relation arbitrageur of the population takes at the
  desks' taker tier (`Ledger::set_taker_tier`, `docs/design/economics.md`
  10.4) and evaluates its edges at that rate;
- a relation arbitrageur counts one contract a lot
  (`RelationArbitrageur::with_lot_contracts`): a lot of `lot` contracts of
  `M` is one contract of `lot * M`, the same size, price and fee;
- it reads, for each book, the levels a package sweeps from the best one
  (the worst of their prices and the sum of their lots) instead of the
  best level alone;
- until the first funding record it reads the venue's rate of a zero
  premium (the interest rate's share, ECON 15), as the gateway predicts
  the next funding (`docs/design/gateway.md` 13.8.2).

Measured with `examples/takers_probe.rs` (two strikes a chain), 20
minute runs of seeds 1 to 16 start 15 to 20 relation packages each, both
legs filled in all but one or two, from about the fifth to the twelfth
minute on, at most about two a minute against some 6,000 evaluations;
the same runs without the terms start none. The first desk (calendars
and the perpetual basis, `tau` 0.05 USDC on 1 XYZ, the fastest) takes
them and reaches its 20 packages a run; the others, with thresholds of 5
to 10 bp, wait for a larger dislocation, and the parity desks find no
positive edge in a market whose options are quoted around one surface.
The terms are recorded in the fundamental block at version 17
(`RFULL_CONFIG_SCHEMA_MARKET_ARBITRAGE`: version 16's bytes followed by
the tier); a population without them keeps version 15 or 16 byte for
byte, so every run recorded before replays and re-simulates with its
arbitrageurs as they ran. They are not part of the soft continuity
identity.

**As implemented (live market, feat/liquidation-impact).** The `serve`
presets `seconds` and `short` run with liquidation and the insurance
fund on (ADR 0014 section 4.2: `liq.target` `MaintenanceBuffer`,
`liq.max_slippage` 0.01, `liq.option_max_slippage` 0.05, `liq.bankrupt_wait` 30 s, `liq.max_levels` 10, `largest-mm`, a fund of
1,000,000 USDC, `adl.max_shift` 0.10) and with a transient
`linear-impact` index (ADR 0017 section 2.1: `lambda` 0.000003 per XYZ
on spot, the perpetual and the futures, a cap of 0.02 a step, a one
minute half life and a level bound of 0.03), so a 1,000 lot perpetual market order moves the index
by about 30 bp and the move decays back within minutes. Since ADR 0017
section 2.2 `lambda` is at most that and follows the depth of the roster:
about 10 bp for the same order with the factory one. `continuous`
gets liquidation and keeps an exogenous index. A count of takers
(`scenario.bots.takers`) keeps liquidation and drops the impact.
`crates/xynthex-scenarios/tests/live_market.rs` (release, `make gate`)
liquidates an account a crash takes under water and measures the
impact of an injected order and its decay;
`examples/impact_probe.rs` prints the figures.

**As implemented (value agents, ADR 0029).** The `serve` presets
`seconds` and `short` add eight value agents to the taker population
(`TakerProfile::value`, set by `RFullConfig::with_value_agents`;
`xynthex_agents::value_taker`), five on the perpetual and three on spot,
ids from 4,401. The host keeps the index without the order flow's impact,
`I_t * exp(-L_t)` with `L_t` the impact level of ADR 0017 section 2.1
(`xynthex_kernels::fundamental::without_impact`), and at each delivery of
marks gives each agent the value of its delay before (0.2 to 5 s). The
agent adds its own noise (5 to 20 bp, on its `INFO` stream), averages,
and at its Poisson arrivals (a mean of 1 to 15 s) sends a market order
toward its estimate when the book's middle is at least its threshold away
(8 to 20 bp); within a quarter of the threshold it closes its position.

Measured with `examples/impact_probe.rs` (two strikes a chain, 480 s, a
1,000 lot perpetual buy at 120 s), the index move against the same run
without the order:

| Seed | Value agents | 1 s | 5 s | 30 s | 60 s | 120 s | 180 s |
|---|---|---|---|---|---|---|---|
| 7 | no | 29.7 | 28.9 | 22.3 | 15.5 | 8.2 | 4.8 |
| 7 | yes | 29.6 | 25.6 | 14.8 | 8.8 | 9.2 | 5.3 |
| 11 | no | 29.9 | 28.5 | 19.6 | 14.7 | 10.7 | 5.6 |
| 11 | yes | 29.9 | 25.0 | 11.0 | 11.2 | 11.5 | 6.2 |

In basis points. They take back a third or more of what is left at 30 s,
and as they close their positions the later path is about the one without
them. With no large order they send 70 to 110 orders in the 480 s. The
agents are recorded in the fundamental block at version 20
(`RFULL_CONFIG_SCHEMA_MARKET_VALUE`: version 19's bytes followed by the
list) and need the bounded impact (`takers.value` otherwise); a run
without them keeps its version byte for byte. They are not part of the
soft continuity identity. `crates/xynthex-scenarios/tests/value_agents.rs`
runs, replays and re-simulates one.

**As implemented (XM6-22).** A lockstep run over R-FULL, an R-M3 variant
or a library scenario declares its controlled agents in
`RFullConfig::controlled`: `count` agents from id 41 (`CONTROLLED_FIRST`),
each on the account of its number, endowed as every agent, with one
descriptor (tier `External`) and one decision step (DES-MARL 1 and 3).
Its initial config and agents blocks carry R-FULL version 8
(`RFULL_CONFIG_SCHEMA_LOCKSTEP`):
version 4's initial config, and the agents block of version 3 followed by
the controlled record, so the ids, the descriptor and the step enter the
scenario hash and the `RunId`. The library extension is present for a
library scenario and absent otherwise. The fundamental block is at
version 8 for an exogenous run and at version 7 (the feedback block of
XM6-13, base 8) for a lockstep run with feedback, so the two compose.
Version 8 is written only with
controlled agents, so every other manifest is unchanged, and a lockstep
run refuses external accounts and feeds. The host
(`xynthex_scenarios::lockstep_rfull`) wraps the R-FULL hooks: a decision
timer every `step` from the start is the only decision delivery; reports,
marks with the index, listings, settlements and funding flows of a
controlled account are delivered for the next decision (DES-MARL 4.1).
`write_rfull_lockstep_run` writes the episode with clock mode `Lockstep`,
tier `External`, the lockstep group and its refusals, and the run replays
with `replay_rfull_dir`; `lockstep_rfull_scenario_hash` gives the seed
free scenario hash a training block declares.

**As implemented (XM5-11).** Scenario block version 2 is version 1's
layout with `agents` a list of `(agent u32, from, to, behaviour u8)`,
0 `focus` and 1 `withdraw`. An empty list encodes as version 1's, so a
scenario without windows (the jump crash, the vol spike, the expiry
pinning) keeps version 1 and its bytes; version 1 with windows, or
version 2 without, is refused. The occurrence block (version 1) adds the
kinds 2 (funding squeeze: the perpetual, the gated instants, the rate),
3 (expiry pinning: the expiry, the strike, the tolerance) and 4
(liquidity withdrawal: the books, the base, withdrawn and empty spans,
the largest ratio). Presets `RFullConfig::funding_squeeze`,
`expiry_pinning` and `liquidity_withdrawal`; goldens in
`crates/xynthex-scenarios/tests/library_flow.rs`, run by `make ci`.

## 7. The five scenarios

Each scenario is the common base of section 2 plus what its table
states. "Golden" lists what XM5-10 or XM5-11 stores: the seed, and the
input and output hashes on both CI targets, checked against the replay
(CORE 9 items 2 to 4), with the occurrence condition checked from the
output tape.

### 7.1 Jump crash (XM5-10)

Mechanism: one scheduled jump in the fundamental's log price. The index
follows the fundamental, so every mark, the forward curve and the
collateral views see it at the next sample.

| Parameter | Value |
|---|---|
| Scheduled jump | step 105 (`t_0 + 10.5 s`), `log_jump` = -0.25 (a fall of 22.1 %) |
| Background jumps | the base: `jump_rate` 50, `jump_mean` 0, `jump_std` 0.01 |
| Liquidation | on, as `rm3_liquidation(seed, true)`: `liq.target = Flat`, `liq.max_slippage` 0.05, `liq.max_levels` 10, fund 1,000,000 USDC |
| Leveraged account | 12,000 USDC; ten market buys of 10 perpetual lots at `t_0 + 0.5 s`, then every 1 s, the last at `t_0 + 9.5 s` |
| Fundamental | the base; not the declared jump kernel of `rm3_liquidation`, which the scheduled jump replaces |
| Instruments | the full R-M3 listing |
| Agents | the base agents and the leveraged account |
| Golden seed | 51 |

The buys are 1 s apart and half a second off the mark instants, so the
perpetual maker has requoted its 10 lot ask at the mark between two
buys (`market_maker.rs:14-16`), and every buy is before the jump. The
noise flow reaches the perpetual on one arrival in 647 (`BOOKS`), so
the ask is rarely touched between two buys.

Why the leveraged account is liquidated. A perpetual lot is 1 XYZ.
Let `q` be its long position, `p` its mean entry price and `M` the
perpetual mark after the jump. The maintenance requirement is
`0.05 * q * M` (`mm_rate`, `collateral.rs:34`), and `LiquidationDue`
lists the account when its equity `12000 + q * (M - p)`, less fees, is
below it. Before the jump the index is 1000 within 0.5 USDC (the
diffusion over 10 s, section 7.4), so `p` is at most 1002 (the ask is
`h` = 0.2 % above the mark) and at least 1000; after it
the perp mark is the index `1000 * exp(-0.25)` = 778.8 plus the basis
(about +2.5 USDC), so `M` is about 781. The account is due when
`12000 < q * (p - M + 0.05 * M) = q * (p - 742.2)`: for `p` = 1002,
`q > 46.2`; for `p` = 1000, `q > 46.6`. So `q >= 47` suffices for every
`p`, and five full buys (50 lots) reach it; the ten buys give up to 100
lots, whose initial margin, `0.10 * 100 * 1000` = 10,000 USDC, fits the
12,000. At 100 lots the equity after the jump is about -10,300 USDC, so
the insurance fund is drawn too.

Occurrence condition: `I(t_0 + 11 s) <= 0.80 * I(t_0 + 10 s)`, where
`I(t)` is the index update published at `t` (ECON 4). The jump alone
gives `exp(-0.25)` = 0.7788; the diffusion over 1 s is about 1.4e-4 of
the price. The condition also requires one `LiquidationDue` output
naming the leveraged account in `[t_0 + 10.5 s, t_0 + 12 s]`, so the
jump reaches the ledger.

Golden (XM5-10): seed 51 meets the condition with `I(11 s) / I(10 s)` =
0.77895 and the first `LiquidationDue` naming the account at `t_0 + 11 s`.
The leveraged account keeps the far resting buy of `rm3_liquidation` it
places at its first wake. Without the scheduled jump the same seed misses
the condition.

What makes it a golden: the jump is at a fixed step whatever the seed,
and it drives the full chain index, marks, collateral, liquidation and
insurance draw, all `CrossPlatform`.

### 7.2 Vol spike (XM5-10)

Mechanism: a scheduled regime raises `sigma` for 9 s (a compressed
day), then restores it.

| Parameter | Value |
|---|---|
| Regime at step 45 (`t_0 + 4.5 s`) | `sigma` 8.0; jumps as the base |
| Regime at step 135 (`t_0 + 13.5 s`) | `sigma` 0.8; jumps as the base |
| Instruments | the full R-M3 listing |
| Agents | the base agents |
| Golden seed | 52 |

The high regime covers steps 45 to 134, 90 steps; the base regime
before it covers steps 1 to 44.

Occurrence condition, on the `Fundamental` outputs of the output tape
(`VenueOutput::Fundamental`, one per step, the value `S_n` of step `n`)
and in exact `Decimal`: with `q_n = (S_n / S_{n-1} - 1)^2` rounded
half to even to 18 decimals, the sum of `q_n` over the 90 steps 45 to
134 is at least 25 times the sum over the 43 steps 2 to 44, scaled by
90 / 43. Step 1 is left out of the baseline because `q_1` needs `S_0`,
which is a configuration value, not an output. The expected ratio is
100 (a tenfold `sigma`); 25 is a fivefold rise. With Gaussian steps the
ratio is 100 times an F(90, 43) variable, below 25 with probability
1.5e-8; the background jumps add one jump in about 6e5 steps
(`jump_rate` 50 a year on a 0.1 s step). The condition uses no
transcendental, so it is the same on both targets.

Golden (XM5-10): seed 52 gives a scaled ratio of 81.6, above 25. Without
the regimes the same seed misses the condition.

What makes it a golden: the switch instants are fixed; the seed changes
only the path within each regime.

### 7.3 Funding squeeze (XM5-11)

Mechanism: an agent window of `focus` on the perpetual (section 4,
the focus beyond the near future). Every noise trader buys it, its
maker sells into the flow and skews its quotes up with its short
inventory, so the perpetual's bids stand above the index, the premium
index exceeds `cap + c_1` and funding pays at `+cap`.

| Parameter | Value |
|---|---|
| Window | `focus`, every noise trader, `[t_0 + 1 s, t_0 + 13 s)` |
| Focus instrument | the perpetual |
| `buy_per_mille` | 950 |
| `max_lots` | 1 |
| `maker_skew` | 0.04 of the mark at the limit, the whole run (below the 0.05 bound of `rfull.rs:691-700`) |
| `maker_limit` | 120 lots, the whole run |
| `ladder` | 3 levels a side, 1 tick apart (`RFullConfig::ladder`); it sets every linear maker and the options maker (`rfull.rs:1067`, `:1078`), so the option books hold three times the resting orders |
| Funding | as the base: `cap` 0.75 %, `c_1` 0.05 %, `H` 3 s, samples every 1 s |
| Instruments | the full R-M3 listing |
| Agents | the base agents |
| Golden seed | 53 |

The binding figure. The rate is `premium + clamp(interest - premium,
-c_1, c_1)`, then clamped to `[-cap, cap]` (`funding.rs:223-230`). The
interest term over 3 s is below 1e-8, so the rate is `+cap` exactly
when the interval's mean premium `Pbar` is at least `cap + c_1` =
0.80 %.

Invalid samples. A premium sample needs both impact prices: a book
with no ask or no bid for the impact quantity gives no sample
(`funding.rs:165`), and `Pbar` is the mean of the valid samples only.
An interval with no valid sample has `Pbar` = 0 and does not pay
`+cap`; the condition counts it as a miss.

The model behind the figures. The 10 noise traders arrive at 1 a
second each (`noise_trader.rs:74`), so the perpetual takes about 9.5
market buys and 0.5 sells of 1 lot a second in the window. Its maker
quotes `bid = mark * (1 - h - s)`, with `h` = 0.2 % and
`s = maker_skew * q / limit` (`market_maker.rs:9-11`), in orders of
10 lots (`rfull.rs:888`), requoted at each mark, every 1 s; it drops a
level that would take it past the limit (`market_maker.rs:316-318`).
With `q` short, the premium sample is
`(bid - I) / I ~ 0.04 * |q| / 120 - 0.002`, and `Pbar >= 0.80 %` needs
`|q|` at least 30 lots at the requotes the samples see. One level of 10
lots would be emptied within a second about half the time, leaving no
ask; the three level ladder keeps 30 lots on the ask, and a limit of
120 stops the ask only near the end of the window. A Monte Carlo of
this flow and maker on 20,000 seeds (Poisson arrivals, the requote at
each mark seen by the next sample, the index diffusion of the base)
gives `Pbar` at the funding instants at 9 and 12 s with a first
percentile of 1.03 % and 1.81 % (medians 1.60 % and 2.49 %), and a miss
of either in 0.08 % of the seeds: half of the misses are `Pbar` under
0.80 % at 9 s, the rest come from an interval of 12 s with no valid
sample. The mark's basis follows the book up, which only raises
the bid; the model leaves it out.

Occurrence condition: the funding records (ECON 15.3) at `t_0 + 9 s`
and `t_0 + 12 s` both have `rate = +cap` exactly. The funding instants
at 3 and 6 s are recorded and reported, not gated: the inventory, and
so the premium, is still building. The first instant after the window,
at `t_0 + 15 s`, is recorded and reported, not gated.

What makes it a golden: the flow is on in a fixed window, and the
modelled premium clears `cap + c_1` in at least 99.9 % of seeds.

Golden (XM5-11, seed 53): the rates at 3, 6, 9, 12 and 15 s are
0.000635, then `+cap` = 0.0075 at each of the other four. Without the
window and the focus the same seed pays 0.0000000038 at every instant.

### 7.4 Expiry pinning (XM5-11)

Mechanism: a regime with a pull draws the fundamental to one listed
strike above the start price before the daily expiry of day 1, so the
settlement price lands on that strike, where it would not land without
the pull. The option holders' exercise (strictly in the money, ADR
0002) then turns on a few hundredths of a USDC.

| Parameter | Value |
|---|---|
| Expiry | the daily expiry of compressed day 1, at `t_0 + 12 s` |
| Pinned strike `K*` | 1010 USDC: listed with the day 1 daily chain at the start, on the grid around `S_0` = 1000 with spacing 10 (ECON 3.9) |
| Regime at step 60 (`t_0 + 6 s`) | `sigma` 0.8, `jump_rate` 0, pull `(1010, 0.1)` |
| Regime at step 121 (`t_0 + 12.1 s`) | the base, no pull |
| TWAP window | 2 s: fixings in `(t_0 + 10 s, t_0 + 12 s]` |
| Instruments | the full R-M3 listing |
| Agents | the base agents |
| Golden seed | 54 |

The arithmetic. The step `dt` is real time: 0.1 s is `3.17e-9` of a
year, and `mu` is 0. One step's diffusion is
`sigma * sqrt(dt)` = 4.5e-5 of the price, 0.045 USDC; over 12 s it is
0.49 USDC, over 6 s 0.35 USDC. So at step 60 the fundamental is 1000
within about 1 USDC and the log distance to 1010 is
`ln(1.01)` = 0.00995. Each pull step multiplies it by 0.9: after 40
steps (`t_0 + 10 s`, the window opens) the gap is 0.15 USDC, after 50
steps 0.05 and after 60 steps 0.02. Under the pull the diffusion has a
stationary deviation of `0.045 / sqrt(1 - 0.9^2)` = 0.10 USDC.
Background jumps are off inside the pull regime; at the base
`jump_rate` they would add one jump in about 6e5 steps anyway.

A model of these steps on 200,000 seeds gives the fixing at 12 s at
1010 - 0.016 USDC with a deviation of 0.094, and the mean of the two
fixings at 11 and 12 s at 1010 - 0.031 with a deviation of 0.077; the
largest distance seen is 0.42 USDC.

Occurrence condition: the settlement record at `t_0 + 12 s` for the day
1 daily expiry has `|A_T - 1010| <= 0.5` USDC (ECON 9 step 2), and the
expiry's options settle by ECON 9 step 4 with the 1010 call and put
both in the `Settle` inputs. Without the pull, `A_T` is 1000 within
0.5 USDC (one deviation over 12 s) and the condition needs a move of
about 9.5 USDC, 19 deviations: it fails in every seed, so it is not
vacuous. With the pull, 0.5 USDC is more than five deviations of the
modelled `A_T`.

What makes it a golden: the pull is a fixed regime, so the settlement
lands at the strike for every seed; the golden fixes the side of the
strike and every exercise amount.

As implemented (XM5-11): the condition reads the expiry record (ECON 9)
at `t_0 + 12 s` from the output tape; "in the `Settle` inputs" is read as
its settlement records holding the 1010 call and put, identified by
their listing outputs. Golden (seed 54): `A_T` = 1009.893714, 0.106 below
the strike. Without the pull the same seed settles at 1000.192026.

### 7.5 Liquidity withdrawal (XM5-11)

Mechanism: an agent window of `withdraw` on every maker. The makers
cancel their resting orders and stop quoting; the noise traders keep
sending orders into books with only the arbitrageur's and the residual
liquidity.

| Parameter | Value |
|---|---|
| Window | `withdraw`, every linear maker and the options maker, `[t_0 + 4.5 s, t_0 + 7.5 s)` |
| Instruments | the full R-M3 listing; the condition reads spot and the perpetual |
| Agents | the base agents |
| Golden seed | 55 |

Occurrence condition, on the L2 market data outputs (CORE 5.5) of spot
and of the perpetual: the time-weighted mean of the resting quantity at
the best bid plus the best ask over `[t_0 + 5 s, t_0 + 7.5 s)` is at
most 10 % of the same mean over `[t_0 + 1.5 s, t_0 + 4 s)`, for each of
the two books; and at least one instant in the window has one side of
one of the two books empty. The first 0.5 s of the window is excluded
so the cancels have landed.

What makes it a golden: the window is fixed, and the cancels are
commands of the makers on the tape.

As implemented (XM5-11): the depth is rebuilt from the level outputs of
each book in tape order, timed by their inputs, and integrated as a step
function; a side counts as empty for a positive span inside the window.
Golden (seed 55): both books hold nothing at the top over `[t_0 + 5 s,
t_0 + 7.5 s)` (ratio 0 for each). Without the windows the ratio is 1.

### 7.6 On the live process (XM6-14)

**(new)** The five scenarios run on the live process of ADR 0017: the
internal kernel `GbmJump`, stepped by the live adapter
(`LiveFundamental`, XM6-12) at the class 1 slot of each step, with the
scheduled jump, the regimes, the pull and the regime chain of section 3
in that kernel. Nothing in their scenario or occurrence blocks changes,
so the scenario hashes, the golden seeds and the input and output hashes
of section 7.1 to 7.5 stay as they are: no golden moves.

Every library scenario is in ADR 0006 mode `exogenous` (section 2;
DES-BENCH 2): the feedback term is present and off, and the manifest
records the mode in the R-FULL fundamental block (version 6, not the
feedback version 7). So each supports the claims of the `exogenous` row
of ADR 0017 section 3 and none of the `linear-impact` row. The one
feedback run of the library is the jump crash of XM6-13, `linear-impact`
in its manifest; it is not a library golden.

| Scenario | Occurrence condition (X-M5 plan 6.2; section 7) | ADR 0006 mode |
|---|---|---|
| Jump crash | 7.1: `I(t_0 + 11 s) <= 0.80 * I(t_0 + 10 s)` and one `LiquidationDue` of the leveraged account in `[t_0 + 10.5 s, t_0 + 12 s]` | `exogenous` |
| Vol spike | 7.2: the sum of `q_n` over steps 45 to 134 at least 25 times that over steps 2 to 44, scaled by 90 / 43 | `exogenous` |
| Funding squeeze | 7.3: the funding records at `t_0 + 9 s` and `t_0 + 12 s` both at `rate = +cap` | `exogenous` |
| Expiry pinning | 7.4: `abs(A_T - 1010) <= 0.5` USDC at `t_0 + 12 s`, with the 1010 call and put settled | `exogenous` |
| Liquidity withdrawal | 7.5: top of book depth over `[t_0 + 5 s, t_0 + 7.5 s)` at most 10 % of that over `[t_0 + 1.5 s, t_0 + 4 s)` on spot and the perpetual, and one side empty once | `exogenous` |

Both golden tests (`crates/xynthex-scenarios/tests/library.rs` and
`library_flow.rs`) check that the adapter saw trades, that the mode is
`exogenous` in the configuration and in the manifest, and that the
occurrence condition holds. `xynthex record scenario` prints the mode
with the occurrence figure.

**Registry entries.** XM6-14 adds one full form entry per scenario
(with `outputs.xt`; DES-BENCH 10.2), recorded with
`RECORD_SET=live sh scripts/registry-record.sh` at the commit named in
`index.txt`. They are not gate entries: `gate.txt` keeps the X-M5
entries. The entries:

| Scenario | Entry id | Mode |
|---|---|---|
| Expiry pinning | `daaffa7ab9b8a8029d9e88a9fcc2fb39c03fdf1eb4a6882be5e4fa35a85e04fc` | `exogenous` |
| Funding squeeze | `695f81394c4ea977f6374e8d8fa08d8b31a5466960d906c8785ff59c06451ef5` | `exogenous` |
| Jump crash | `8a1cde873a3722db1a1b4dc55a1d3a14f12132a9c8ea104b4dc63ee2801c18c9` | `exogenous` |
| Liquidity withdrawal | `fa6352afca7a3520dc460450646b29e439988afc9b59653e24c95abf5035412f` | `exogenous` |
| Vol spike | `dd58ee19134a04d555fa65a75a93b1a86eb8c5ff8f43a308ce8785c6314b9f33` | `exogenous` |

All five are recorded at `f5b56d42` on `aarch64-apple-darwin`; their
input and output hashes equal the goldens of 7.1 to 7.5.

## 8. Summary for the slices

| Scenario | Slice | Mechanism | Golden seed | Tier | Condition source |
|---|---|---|---|---|---|
| Jump crash | XM5-10 | scheduled jump | 51 | `CrossPlatform` | index updates, `LiquidationDue` |
| Vol spike | XM5-10 | scheduled regime | 52 | `CrossPlatform` | `Fundamental` outputs |
| Funding squeeze | XM5-11 | agent window `focus` | 53 | `CrossPlatform` | funding records |
| Expiry pinning | XM5-11 | scheduled regime with pull | 54 | `CrossPlatform` | settlement record |
| Liquidity withdrawal | XM5-11 | agent window `withdraw` | 55 | `CrossPlatform` | L2 outputs |

The thresholds above are the gate. If the slice that builds a scenario
finds that its golden seed misses the condition, it changes the
mechanism's parameters, never the condition, and amends this document
in the same MR.
