# ADR 0017: the live fundamental and the feedback term

Status: accepted (design slice XM6-03 of `docs/plan/x-m6.md`, applying
D5 and D6 and the N-OCS1 fallback). With it ADR 0006 moves from
"proposed" to accepted. A choice marked **(new)** is introduced here;
every other statement cites its source.

## Context

- ADR 0006: the fundamental is exogenous by default; feedback from order
  flow is a declared run parameter recorded in the manifest; "the
  fundamental process must run live on the simulated clock (INV-B:
  OptionChain-Simulator today precomputes paths)".
- X-M6 plan block 3: OptionChain-Simulator generating on the simulated
  clock as the fundamental source, and ADR 0006 feedback as a declared
  run parameter. D5: the live process is `CrossPlatform`. D6: linear
  impact on signed traded volume first, an imbalance kernel later; gate
  item 1 needs one run with feedback on.
- The N-OCS1 fallback (plan section 4 and section 7): if the
  OptionChain-Simulator live process is not ready when XM6-03 closes,
  the internal kernel of `xynthex-kernels` runs live on the simulated
  clock with the feedback term, block 3 is amended, and the exit is not
  held.

## N-OCS1 is not ready

Checked on 2026-11-18 against OptionChain-Simulator `main` at `1694cf7`
(v0.5.0, the release of #166):

- It is an HTTP service: the step is `Simulator::simulate_next_step`
  (`src/domain/simulator.rs:204`), an `async fn` over a session held by a
  session manager. There is no step function on an injected clock.
- Its randomness is `rand` 0.10 and `rand_distr` 0.6 (`Cargo.toml`), not
  an injected stream of the Xynthex `FUNDAMENTAL` domain.
- Its pricing goes through OptionStratLib 0.24, whose `N(x)` uses `std`
  `exp` and `ln` (CORE 2.4 rule 5; DES-ECON 8.2), so it is not
  `CrossPlatform` (D5; N-OS1 has no `libm` backend).
- No issue for a live process is filed there (N-OCS1 "not started").

So the fallback applies: **block 3 is delivered on the internal kernel.**
The X-M6 plan is amended in the same MR (block 3, N-OCS1, XM6-12 and
XM6-14). OptionChain-Simulator stays a candidate for a later milestone,
under the interface of section 1, if it ever offers one.

## Decision

### 1. The live process is the internal kernel (D5)

The kernel `xynthex_kernels::fundamental::GbmJump`
(`crates/xynthex-kernels/src/fundamental.rs`) already has the interface
the plan asks of OptionChain-Simulator:

- **A step function on the simulated clock.** `GbmJump::step` advances
  one step of `dt` and returns the published value
  (`fundamental.rs:440`). The driver calls it at the class 1 slot of each
  instant `t_0 + n * step` (CORE section 2, class 1 "Fundamental",
  `core-sequencer.md:95`), and the published value is a core input
  written to the input tape before the core executes it
  (`core-sequencer.md:48` to `52`). Nothing is precomputed.
- **An injected stream.** Its draws come from `Stream::new(run_seed,
  StreamKey::new(Domain::FUNDAMENTAL, process, 0))`, and a regime chain
  from `(FUNDAMENTAL, process, 1)`.
- **The number boundary** (`fundamental.rs:39` to `46`): `Decimal`
  inputs of at most 9 decimals converted to the nearest `f64`, ties to
  even; the state stays `f64`; `libm` for `exp`, `log` and `expm1`; the
  output rounded half to even to 9 decimals. No FMA: Rust never contracts
  `a * b + c` into a fused operation unless `mul_add` is called, and the
  kernel calls none. It is `CrossPlatform` (CORE 8.4), as its goldens on
  both CI targets show (`crates/xynthex-kernels/tests/fundamental.rs`).

**The DES-SCEN mechanisms** exist in that process today
(`GbmJump::with_regimes`, `fundamental.rs:322`): regimes (`sigma` and
the jump law), scheduled deterministic log jumps, the pull to a target
price, and the stochastic regime chain. So XM6-14 stays size S.

What XM6-12 adds is therefore not a new process but the adapter seam the
feedback term needs (section 2) and the golden "with the adapter on"; with
it off every golden keeps its hashes.

### 2. The feedback term (D6)

**(new)** A linear impact on signed traded volume, added to the log
return of step `n`:

```text
log_return_n += clamp(lambda * V_n, -c, c)
```

- **Inputs, from the tape.** `V_n` is the signed traded volume in XYZ
  over the `Trade` outputs whose instant is in `[t_(n-1), t_n)`, on the
  instrument kinds the run declares. `feedback.instruments` is a set of
  kinds, not of instrument ids: `spot`, `perpetual` and `dated future`;
  the default is spot and perpetual, and dated futures may be declared
  (accepted 2026-11-18). Options are excluded: their XYZ exposure is not
  an exact quantity. Per trade: `+1` when the aggressor buys and `-1`
  when it sells, times `lots * lot * contract_size` of the instrument,
  exact in `Decimal`. Every `Trade` counts, those of liquidation plan
  orders and of the liquidation spot sale included; an `AdlClose` is not
  a trade and does not count.
- **How the driver reads them (amends CORE 8.4).** CORE 8.4 says the
  process in feedback mode reads the outputs it declares "through the
  same delivery path as an agent". ADR 0017 replaces that: the driver
  reads the committed outputs directly, with no latency and no delivery,
  over the window `[t_(n-1), t_n)`. All those outputs are committed
  before the class 1 input of step `n` (CORE section 2: class 1 runs
  first in an instant), so the term reads only committed outputs. Replay
  reads the published value from the input tape and never recomputes it.
  `docs/design/core-sequencer.md` 8.4 is amended in this MR.
- **Class 0 at `t_n` (XM6-13, carry over m4 of the XM6-12 review).**
  CORE section 2 dispatches class 0 (control) before class 1 in an
  instant, so the outputs of a control input at `t_n` are committed
  before the step at `t_n` and land in window `n`, not `n + 1`. The
  window is then `[t_(n-1), t_n)` plus the class 0 inputs at `t_n`. This
  is harmless while no control input trades: control inputs never add,
  remove or change a resting order (`core-sequencer.md` section 2,
  class 0), so they emit no `Trade`, and `V_n` is exactly the volume of
  `[t_(n-1), t_n)`. A test in a real R-FULL run checks it
  (`each_fundamental_step_reads_the_trades_of_its_window`,
  `crates/xynthex-scenarios/tests/library.rs`).
- **Parameters.** The existing `mode` field of the fundamental block
  (`run_files.rs:1031`, `:1045`, written as `MODE_EXOGENOUS` at
  `:1284`; CORE 10.2, `core-sequencer.md:1642` and `:1751`) takes tag 1
  for `linear-impact` (tag 0 stays `exogenous`). `lambda`, the log return
  per XYZ, a `Decimal` of at most 9 decimals, nonzero, of either sign.
  `instruments`, the set of kinds. `c`, the cap (below).
- **Number boundary.**
  - (a) `V_n = 0` skips the term: nothing is added, as for an absent
    regime term.
  - (b) `|V_n|` is converted with `nearest_f64` (`rng/mod.rs:353`,
    nearest, ties to even, from a `u64` mantissa and a scale), and the
    sign is applied after, which is exact. `lambda` is converted the same
    way and may have either sign.
  - (c) Validation refuses a declared kind whose `lot * contract_size`
    has more than 9 decimals in the run's listing, so `V_n` has scale at
    most 9. A `|V_n|` whose mantissa is `2^64` or more at run time is a
    run fault (`FundamentalError::OutOfRange`, the run stops).
  - (d) **The cap (coordinator decision).** The product is clamped to
    `[-c, c]`, with `c` declared in the manifest as a `Decimal` of at
    most 9 decimals, validated as `0 < c <= 2` (coordinator decision),
    as `log_jump` is bounded to `[-2, 2]` (`fundamental.rs:319`). So
    one step's flow cannot make `exp` overflow. The cap bounds one step
    only: a one-sided flow over many steps can still take the value to
    `OutOfRange`, which is the intended run fault.
  - The term is one IEEE multiplication, the clamp, and one addition to
    `log_return`, after the pull term and before `exp`, with no FMA.
- **Absent when off.** With `mode = exogenous` the term is skipped, not
  added as zero, as the kernel does for absent regime terms
  (`fundamental.rs:35` to `37`), so every existing path keeps its bits
  (XM6-13: an exogenous run with the term present but off gives the
  hashes of a run without it). With the seam off the core fingerprint
  does not move; XM6-12 shows it with the goldens.
- **Manifest: R-FULL fundamental block version 7 (coordinator
  decision, amended by XM6-13).** The live adapter runs only in the
  R-FULL host (R-FULL, R-M3 and the library scenarios), so the feedback
  record is written there, not as R-M2 config schema version 12 as first
  decided. Version 7 (`RFULL_CONFIG_SCHEMA_FEEDBACK`) appends a feedback
  record to the R-FULL fundamental block: `base: u16` (the version the
  run would write without feedback), `lambda: Decimal`, `instruments: u8`
  (bit 0 spot, bit 1 perpetual, bit 2 dated future; other bits and the
  empty set refused), `cap: Decimal`; the block's `mode` is 1. It is
  written only for a feedback run. Unlike versions 5 and 6, which exclude
  each other, version 7 composes with every base:
  - **base 4:** the initial config and agents blocks of version 4, then
    the fundamental block with the feedback record;
  - **base 5:** those of version 5 (the external feeds appended to the
    initial config), then the fundamental block with the record;
  - **base 6:** those of version 6 (with the library extension), then
    the fundamental block with the record.

  In a version 7 file the initial config and agents blocks (and the
  library extension) carry version `base`. The reader decodes the
  fundamental block first, takes `base`, and requires the other blocks
  at version `base`; a `base` other than 4, 5, 6 or 8 (the lockstep base,
  XM6-22) is refused. The R-FULL core
  fingerprint records `CONFIG_SCHEMA` as before, so it does not move.
  XM8-26 adds fundamental block version 12, a market profile, which
  embeds this feedback record (or none) with the same `base` rule, so a
  feedback run with a profile writes 12, not 7
  (`docs/design/core-sequencer.md`, R-FULL groups).
  The f64 multiplication and the clamp are
  `xynthex_kernels::fundamental::LinearImpact`; the driver sums `V_n` in
  `Decimal` (`LinearImpactTerm`).

  **The R-M2 lockstep host** gets its feedback record when XM6-22 and
  XM6-23 bring the live adapter there (exit item 1 and XM6-11 need a
  lockstep training run with feedback on); that record is decided then,
  on the same rules (written only for a feedback run, composing with the
  bases, the scenario hash covering it).
  **As built (XM6-23 part 2):** the R-M2 host runs the live adapter
  (`Rm2Config::feedback`, `exogenous` by default, so every golden keeps its
  path); a feedback run writes its fundamental block at version 12
  (`CONFIG_SCHEMA_RM2_FEEDBACK`, the version first decided here; 11 stays
  reserved for `liq.order = cash-first`, ADR 0014 section 4.1) over the
  base of the other two blocks, 7 to 10 (the lockstep versions
  included), and the scenario hash covers it. `verify --gate` reads the
  mode from every episode of the feedback run at hand
  (`run_files::feedback_of`).
  R-FULL versions 1 to 6, and every other R-M2 fundamental block, read as
  `exogenous`. The scenario hash (DES-SCEN 6.1)
  covers the mode, `lambda`, the kinds and `c`. CORE 10.2 is amended
  (the fundamental block names the mode with its method and parameters,
  `core-sequencer.md:1642` and `:1751`).
- **Determinism tier.** With in-process agents only the run stays
  `CrossPlatform`: `resim` recomputes `V_n` from the same outputs. With
  an `External` controller (lockstep), or in a paced or gateway run, the
  run is reproducible through its tapes only, as every such run (ADR
  0016 section 8; CORE 11).

**The imbalance kernel** (a term in the order book imbalance, not in
traded volume) is left to a later milestone (D6).

### 2.1 Transient impact and the live market (amendment, feat/liquidation-impact)

**(new, 2026-12-22)** The live market had an exogenous index: a 1,000 lot
perpetual market order took about a quarter of the book's depth a side
(about 4,050 lots), the makers refilled within 5 to 250 ms around an
unchanged index, and its price impact was a few basis points of book. The
`serve` presets `seconds` and `short` now run `linear-impact`
(`RFullConfig::with_live_impact`), so net taker flow, the external
accounts' market orders included, moves the index and with it every
maker's quotes.

**Decay.** A permanent impact makes the index a random walk in the net
flow, which the takers' flow need not balance. The term gains an
optional half life `h`, in fundamental steps
(`RFullConfig::impact_half_life`, `LinearImpactTerm::with_half_life`):

```text
x_n = clamp(lambda * V_n, -c, c)      (0 when V_n = 0)
L_n = L_(n-1) * r + x_n,  r = 2^(-1 / h)
log_return_n += L_n - L_(n-1)
```

The step of a trade adds its whole term, as before; the following steps
give it back geometrically, half of it in `h` steps. The process's own
draws are unchanged. `r` is `libm::exp2` of an exact `f64` quotient
(`xynthex_kernels::fundamental::impact_retain`), the level is one IEEE
multiplication and one addition with no FMA, and a level below `1e-12`
is zero, after which a step with no volume skips the term again, as (a)
above. The run stays `CrossPlatform` with in-process agents.

**Bound (QA N37).** The step's cap `c` does not bound a chain of orders:
one a second kept adding levels faster than they decay. The level may
have a bound `m` (`RFullConfig::impact_level_cap`,
`LinearImpactTerm::with_level_cap`; it needs a half life):

```text
L_n = clamp(L_(n-1) * r + x_n, -m, m)
```

The live presets declare `m = 0.03` (`LIVE_IMPACT_LEVEL_CAP`), in log
units: +3.05 % and -2.96 % of the process's own path, whatever the
number, size and side of the orders. An order that keeps the level
inside the bound moves the index exactly as without it.

**Calibration (the live values).** `lambda = 0.000003` per XYZ on spot,
the perpetual and the dated futures (`instruments` = 7), `c = 0.02`,
`h = 600` steps (one minute at 100 ms): a 1,000 XYZ net taker buy moves
the index by about 30 bp at once. Measured with
`crates/xynthex-scenarios/examples/impact_probe.rs` on the `seconds`
preset (seeds 7 and 11, 600 s, an injected 1,000 lot perpetual market buy
against the same run without it): +29.7 and +29.9 bp one second after the
order, +28.9 and +28.5 bp after 5 s, +15.5 and +14.7 bp after a minute,
+8.2 and +10.7 bp after two, and within 4 bp after five; with
`exogenous` the order moved the index by 0.0 bp at every delay. The
takers' own flow barely changes the path: the 10 minute index range was
56.7 and 65.2 bp with the impact against 58.1 and 74.2 bp without, the
largest one second move 4.2 and 4.8 bp against 4.0 and 4.9, with no
fault, no liquidation, the makers quoting and the arbitrageurs trading.
`continuous` keeps `exogenous`: its weak pull to `S_0`, not a
transient impact, bounds it over months.

Measured again with the bound (same probe, seeds 7 and 11): the single
1,000 lot buy moves the index as without it, to the last digit printed:
+29.7 and +29.9 bp after one second, +15.9 and +14.8 bp after a minute,
0.0 and -2.1 bp after five. Fifty buys of 4,000 lots, one a second from
30 s, moved the index 34.9 % without the bound and 3.06 % with it
(release test `chained_orders_stay_within_the_impact_cap`, seed 7); one
every 0.2 s gives the same 3.06 %, and 200 orders 3.06 % and 3.09 %, held
for as long as the orders last (the takers' own flow shifts the path the
move is measured from by a few basis points). The perpetual's mark can
leave the index too: its book premium, an average with a five minute half
life held within 3 %, added at most 43 bp over the 200 orders, so the mark
moved 3.30 % in all and the furthest trade was 4.5 % from the run without
the orders.

**Record.** A half life is recorded only beside the live taker
population with the arbitrage desks' terms: R-FULL fundamental block
version 18 (`RFULL_CONFIG_SCHEMA_MARKET_IMPACT`) is version 17 with its
feedback record `linear-impact` (mode 1, as section 2), followed by the
half life (`u32`). The reader refuses a zero half life and a half life
with an exogenous mode (`feedback.half_life`). A level bound makes the
block version 19 (`RFULL_CONFIG_SCHEMA_MARKET_IMPACT_CAP`): version 18
followed by the bound (`Decimal`), refused outside `(0, 2]`
(`feedback.level_cap`); a version 18 run has none and replays unbounded. A run without one keeps
version 17 or the one before, byte for byte, so every run recorded
before replays and re-simulates as it ran; a feedback run with no half
life keeps the permanent term. The scenario hash covers the half life;
the soft continuity identity does not (the first run after the upgrade
continues `carry.json`).

### 3. What each mode supports (ADR 0006 consequences)

| Mode | Claims supported | Claims not supported |
|---|---|---|
| `exogenous` | information aggregation; convergence of the books to the fundamental; convergence of the marks to it (**new**); agents' PnL under a given price path (**new**) | any discovery or endogeneity of the fundamental |
| `linear-impact` | the effect of the declared impact term with its `lambda` on the books, agents and metrics; comparisons of runs that differ only in `lambda` | price discovery: the term is a declared mechanism, not evidence that order flow discovers value; any claim about other impact laws |

Every registry entry carries the mode in its manifest, so a citation of
a figure names its mode (DES-REG).

## Alternatives considered

- **Wait for N-OCS1.** The plan rules it out: the fallback is decided
  and the exit is not held.
- **Feedback on the order book imbalance first.** D6 orders it later:
  the traded volume is exact and taped, the imbalance needs a declared
  depth and a sampling rule.
- **Feedback through options' delta.** Not exact (it needs the Black-76
  delta of the core kernel per trade), and it would tie the fundamental
  to the mark model.

## Consequences

- ADR 0006 is accepted (its status line points here).
- XM6-12 builds the adapter seam and its golden (on and off), XM6-13 the
  term, its manifest record and its goldens, XM6-14 the five library
  scenarios on the live process with their ADR 0006 mode.
- The X-M6 exit item 1 is met on the internal kernel; item 6 has no
  OptionChain-Simulator release to check.
