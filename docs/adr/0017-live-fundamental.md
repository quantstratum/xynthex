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

### 2.2 An impact nobody can sell back (amendment, QA P75 and P76)

**(new, 2027-01-02)** Who moves the index with its own orders can win by
it: buy, wait for the makers to quote around the higher index, sell. On the
hosted market of 1.2.122, 9,000 XYZ of the perpetual bought in 40 orders
within a second, and sold the same way 3 s later, won 215,000 to 220,000
USDC after fees. Three things paid for it, and each has its own rule.

**What a sweep pays.** Buying `Q` in one sweep of every book costs `c(Q)`
an XYZ over the mark, moves the index by `lambda * Q`, and `Q` sells at
`c(Q)` under the new mark. Nothing is won only if `lambda * Q <= 2 c(Q)` at
every `Q`. `c` is the depth the makers declare, so `lambda` cannot be one
number for every roster. A new run takes

```text
lambda = min(0.000003, 0.7 * min over Q of 2 c(Q) / Q)
```

rounded down to the nine decimals the manifest keeps, over the levels of
every maker of spot, the perpetual and the five futures, the base makers and
those of several books included (`xynthex_scenarios::depth`). The seven books
are added because they can be swept together. Fees are left out: they are a
margin of their own. So deep books move less, as they should: 0.000000736 with
the factory roster (0.000000986 with that of 1.2.122), 0.000000069 with seven makers of the perpetual
that rest 17,000 XYZ a side within half a percent. A maker near its limit
rests less than it declares, which makes `c` larger and the round trip dearer.

**What a second pays.** The makers refill 5 to 250 ms after a fill, around
the mark of the last second, so within one second they sold the declared
depth many times at the old price. Now they quote ahead of the marks: 5 ms
after a trade, the host works out the impact level the next step will have,
and once that is 1 bp away from where they quote, every linear maker, those
of several books included, requotes around its last mark moved by it, first
the side that leads and then the other, as at the marks. The next marks carry
that move, so a maker is nearer to them than before. It counts the trades of
every instrument that moves the index, and moves every book. What is bought in
many orders then costs `lambda * Q / 2` and the spreads, and sells back at no
more: an impact linear in the volume that decays exponentially leaves no round
trip that wins, if every price has it in.

**What counts.** Two accounts of one owner could trade with each other and
move the index for the fees. `V_n` now holds only the trades between a market
maker of the run and somebody else, on the side of that other, whoever
rested: minus what the makers' position changes. A trade between two accounts
from outside, or between one and a taker of the run, counts nothing, whatever
else the order does: it goes by trade, not by order. A quote of a maker that
crosses somebody's resting order counts as that somebody trading with it.

**Changes while a run goes on.** `lambda` is fixed when a run starts. A change
of the roster applied now that would make the books allow less than it, with
0.9 in the place of 0.7, waits for the next run and says why. So about a
quarter more depth goes in at once.

**Measured** with `crates/xynthex-scenarios/examples/round_trip.rs`, seeds 1,
2 and 3, USDC won after fees, the worst case for the venue of the three:

| The factory roster, perpetual | Before | Now |
|---|---|---|
| 1,000 XYZ in 40 orders, back in 40 | +2,059 | -522 |
| 3,000 in 40, back in 40 | +22,380 | -2,704 |
| 9,000 in 40, back in 40 | +220,018 | -13,658 |
| 9,000 in 30, back in one | +56,952 | -34,650 |
| 5,000 in 10, back at once in the perpetual and the futures | +18,213 | -15,493 |
| 3,000, then 10,000 between two accounts, then back | +52,259 | -30,317 |
| 9,000, then 15,000 sold, and a minute for the rest | +284,306 | -23,791 |
| 9,000, then offers at the front of the book | +244,826 | -37,917 |
| Ten rounds of 9,000 in 40 and back in 40 | +2,176,132 | -169,174 |

The table is of the roster of 1.2.122. With the one of ADR 0035, which takes far more before it stops, the same cases went
from +170,827 to +179,199 to -13,485 to -9,166 (9,000 in 40 and back in 40) and from +1,885,906 to +1,988,870 to
-149,915 to -124,760 (ten rounds), and every other one of the table loses. With the two deep rosters every case loses too, and with 20,000 XYZ a side
within 5 basis points, where `lambda` is 0.00000002: 9,000 and 20,000 XYZ, at once and in parts. Nine decimals are enough
there, as the rounding only takes up to 5 % off. Under 1 basis point of flow, some 5,000 XYZ, those makers do not quote ahead, and a
round trip of 1,000 to 5,000 loses 462 to 4,718 USDC. Options are marked and quoted
once a second and do not follow the flow in between: 1,100 to 1,900 XYZ of
them, all the factory makers sell, win 4,000 USDC of a push that costs 36,000.
A 1,000 XYZ order moves the index by about 8 bp with the factory roster,
10 with that of 1.2.122, where it moved 30.

**Record.** Bit 3 of `instruments` in the feedback record says that only what
the makers take counts and that they quote by it; the other values are as in
section 2. It needs a half life and a host that knows its makers, so R-M2
refuses it, and so does a build before this one. A run recorded without it
replays and simulates again as it ran. The execution environment (ADR 0030)
keeps the market it was trained on, without it.

### 2.3 The delta of the options, and who follows the index (amendment, QA P77)

**(new, 2027-01-02)** Section 2.2 leaves two ways to win by moving the index,
with rosters that are not the one of the build.

**Options.** The options makers sell delta too, a push makes it worth more, and
none of it was in `V_n` nor in `c(Q)`. With one desk more that quotes 200
lots a series, up to 1,000, 0.41 % from the mark, somebody who buys calls
and sells puts for 30 s, some 13,000 XYZ of delta, and then pushes the
perpetual won up to 25,000 USDC; with two, 40,000 to 68,000. Now:

- **They count.** An option trade between a maker of the run and somebody
  else is in `V_n` as its delta in XYZ of spot, on the side of that somebody:
  the lots by the size of a contract by the delta of the last mark, which is
  that of the positions (`xynthex_scenarios::flow`). A call bought buys, a
  put bought sells. Before its first mark an option counts nothing, and so
  does less than half a lot of spot. The linear makers quote ahead by it.
- **They are depth.** `c(Q)` takes, beside the levels of the seven books, one
  quote of every options maker in every series of the first listing: an XYZ
  of it costs the half spread, at least half a tick, and the taker fee, by the
  delta. The fee is in here and not in the linear books, because it is most
  of the cost of an option: without it a few XYZ of cheap options would set
  the impact of every roster. Series whose delta is under 0.01 are left out.
  Once is enough: a quote taken comes back at the next mark, which has the
  impact of who took it.

Without the first rule the second would have to count all that an options maker
takes up to its limit, and not one quote. Without the second the first is not
enough: with the options of the third row of the table, which have next to no
spread, buying and selling back the options alone won 370,000 to 403,000 USDC.

**Trend followers.** A momentum taker buys after a push, from the makers, and
its volume moves the index again: who pushed sells at a price others paid for.
With four more of 2,000 lots each a push of 3,000 XYZ of the perpetual won up to
14,900 USDC. What a momentum taker of the run trades does not count now, one
that "Apply now" brought to the run included (QA P78). It says nothing of the
index that is not in the index already. Every other taker
counts, those that revert to the mean too: they go against the push.

The roster of the build keeps its `lambda`, 0.000000736: its options makers
show too little to be the minimum. Measured with `round_trip` and its
`--options`, USDC won after fees, every seed:

| Roster | `lambda`, e-9 | Before | Now |
|---|---|---|---|
| One more options desk, 200 and 1,000 lots | 255 | +8,070 to +25,138 | -79,259 to -28,047 |
| Two more | 156 | +40,267 to +67,552 | -91,174 to -35,210 |
| Options of 1,000 lots at 0.03 %, factory books of 1.2.122 | 21 | +166,436 to +219,623 | -82,736 to -18,808 |
| The same, books of 20,000 XYZ a side in 5 bp | 11 | -50,527 to -16,089 | -56,226 to -15,303 |
| The same, makers of half and of a tenth the size | 15, 20 | not measured | -55,699 to -13,054 |
| Four more momentum takers, 8 seeds | 786 | -19,743 to +14,928 | -8,343 to -538 |

The first four are 30 or 90 s of options and then 9,000 to 20,000 XYZ of the
perpetual in 40 orders and back; the last is 1,000 and 3,000 XYZ, back after 5
and 10 s. The 22 attacks of section 2.2 still lose with the roster of the build.

**What was tried for liquidations (QA P70) and left out.** Not counting the
trades of a liquidation either changes nothing that can be measured: with 48 M
USDC of others' positions at the edge of their margin, the attack of ADR 0014
section 4.2 wins 40,000 to 48,000 USDC in seven of eight runs with it and in
seven of eight without. At 24 M it loses 3,000 to 41,000 with the roster of the
build. A slippage cap of 0.5 % instead of 1 % takes most of what is left: the
attack fitted to it ends between -3,408 and +5,840 at 48 M, and at 24 M between
+3,999 and +4,958, where the one fitted to 1 % lost. It is not taken here: section 4.2
of ADR 0014 has it closing less in a fall, and that was not measured again.

**Record.** Bit 4 of `instruments` in the feedback record, only beside bit 3. A
build before this one refuses it, and a run recorded without it replays and
simulates again as it ran.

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
