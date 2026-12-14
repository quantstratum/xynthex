# Incremental account figures under the scenario rule

Status: approved (revision 3, after the review of revision 2). The implementation
follows in reviewable steps (section 10).

Inputs:

- ADR 0014 section 6 as amended by XM3-13b (the admission bound and the
  reducing test);
- `xynthex_core::scenario_exact` (the exact `i128` path of XM4-00);
- `xynthex_core::scenario_margin` (`legs`, `set_terms`'s callers
  `admission_exact`, `reduces_risk_with`, `position_figures`,
  `collateral_view_with`, and `collateral_losses`);
- `xynthex_core::risk::Gate::check` and `check_pm`;
- the R-M4 profile of 2026-11-13 (section 1).

Code references are to `main` after !123.

## 1. Why

R-M4 is R-FULL on the real calendar with the B4 listing and its hundreds of
options, under `xynthex-scenario-pm/1`. After !123 (one `tau_eff` per
window and instant), `RFullConfig::rm4(7, 1)` costs 109 s of release wall
time per simulated minute, AFAP, on the M4 with nothing else running. That
is 72,832 inputs per simulated minute.

A 30 s sample, as shares of the main thread (`Venue::apply`, 20,893
samples):

| Where | Share |
|---|---|
| `Gate::check` | 91% |
| `admission_exact` (two calls in the reducing test, one in the bound) | 53% |
| ↳ `set_terms` | 20% |
| ↳ `legs` | 20% |
| ↳ `collateral_losses` | 12% |
| `collateral_view_with` | 23% |
| ↳ its `set_terms` (two sets) | 9% |
| ↳ the ledger's own `collateral_view` | 8.5% |
| ↳ its `legs` | 4% |
| the ledger memo (cash, fees) | 6% |
| the reference engine | 4% |

The fast path answers every call: 245,080 of 245,080 per simulated
minute. A call sees 468 lines, 468 legs and 459 orders on average, 640
lines at most. The market makers carry hundreds of option positions and
resting quotes, and every check rebuilds and folds all of them up to
four times.

## 2. The four evaluations of one check

`Gate::check` asks for four distinct figures. They are distinct by design
(XM3-13b), so none can reuse another's result.

### E1: the collateral view

`collateral_view_with` calls `position_figures(positions)`. The lines are
the held non-spot positions only: no order lines. For each set (`im`,
`mm`):

```
figure_set = round_up_to_cash_scale(S + F + G)
```

That is `set_terms`'s own figure. Without orders `S = max(0, max_s R_s)`.
`view.im` and `view.mm` are those figures in cash quanta. The ledger's
`collateral_view` (cash, equity, collateral) is computed first and is not
part of this note.

### E2 and E3: the reducing test

They run only when `Ledger::is_risk_reducing` passes ECON 11.2's
per-instrument test. Each is `admission_exact`, unrounded:

```
before = max(D(held, resting), S) + F + G         on held + resting
filled = max(D(after, resting), S') + F' + G'     on after + resting
d      = collateral_losses(held, [order])[0]      against held, not after
reducing  <=>  d + filled <= before               (unrounded Decimals)
```

Here `after` is `held` with the order filled (a zero position removed), and
`resting` is the account's own resting orders as `check_pm` builds them
(spot excluded, see section 4.4). `d` is not clamped at zero.

### E4: the admission bound

It runs when the order is not exempt:

```
required = round_up_to_cash_scale(max(D, S) + F + G)   on held + resting + order
```

The candidate order is appended last to `resting`. Under a replace, the
order being replaced is not in `resting`.

`S`, `F` and `G` are `set_terms`'s `im` terms over that evaluation's lines
and orders. `D = sum_o max(0, d_o)` over that evaluation's orders, from
`collateral_losses` in order (section 4.3).

## 3. Inputs, and where they change

Driven by the mutation points `legs`, `collateral_losses` and `set_terms`
read, not by a list of events:

| Input | Read by | Mutation point |
|---|---|---|
| a position | `legs` (contracts), `collateral_losses` (closable) | the ledger's position writes |
| the resting order set of an account | `check_pm` (`own`), `legs`, `collateral_losses` | the resting order store (accept, cancel, replace, fill, expiry) |
| an instrument's mark | `legs` (the line's `mark`, the leg's `mark`), `collateral_losses` (`m`) | `Prices::mark`'s store |
| the index | `legs` (every option leg's `underlying_price`) | `Prices::index`'s store |
| an option's dense scenario values | `set_terms` (`X_s`, `max`, `max_scale`, `complete`) | `DenseScenarios::set` and `remove` |
| an instrument's spec (kind, lot, contract size, tick) | `legs`, `collateral_losses` | listing; static after |

An option's mark and its dense values are written in the same
`record_marks` step: the mark into `self.marks`, then `set_scenarios`. So
both change in one step, before the next check.

The stores the record reads journal their writes: the ledger's positions
and the order table's entries are written only through journaled methods
(step 1a), the venue reports every mark it writes, and each evaluation
site drains the journals before it reads. In debug builds (every `make ci`
test), each answer also builds a fresh `legs()` and checks the record
against it (section 6). A missed mutation point therefore fails a test, not
a figure. Release builds, the `make gate` runs included, do not run the
oracle.

## 4. The state

### 4.1 The record

The state is one `AccountPm` record per account under the rule. It keeps
the integers `set_terms` forms, at one storage scale `K*`: the largest `K`
over the record's lines and orders, so at most 28 when the record exists.

### 4.2 Per line

Per line (a non-spot instrument with a position or a resting order):

- whether it holds a position (E1 reads only those lines);
- the contracts `q` at `K*`, the multiplier `m`, `lot`;
- `X_s` at `K*` for both sets, and `x0` (the mark);
- the `full` flag (`q > 0` on an option);
- the line's scale contributions: `lot + ms` is static per instrument;
  `x_scale`, the mark's scale and the orders' `limit_scale` change;
- the line's terms of the bound `A`.

### 4.3 Per account

Per set, with the scenario count `n` (15 per set on the default grids):

- `P[s]`: the sum over position lines of the `R_s` term,
  `-(q m X_s)` if `full` and `q m (x0 - X_s)` otherwise.
- `O[s]`: the sum over resting orders of `max(0, c (lim - X_s))`, with
  each order's term vector kept, so a cancel or fill subtracts it.
- The short option floor, factorized. `F = rate * U * sum_i short_i * m_i`
  over option lines, with `short_i = max(0, -(q_i + sells_i))`. `U` is the
  index and the rate is per set, so the record keeps the sum
  `Σ short_i m_i` and two variants: with the resting sells (E2 to E4) and
  without (E1). An index change then costs O(1), not O(option lines).

  The common scale of that sum, explicitly:

  - `short_i` is an integer at scale `lot_i` (`fixed(contracts, lot)`, as
    `set_terms` forms it), and `m_i` is the multiplier's mantissa at its
    scale `ms_i`, so `short_i * m_i` is at scale `b_i = lot_i + ms_i`.
  - The record keeps `T = Σ_i short_i * m_i * 10^(L - b_i)` at the common
    scale `L = max_i b_i` over the record's option lines. Every term is
    shifted up by a non-negative power, so `T` is exact.
  - An evaluation's floor at its `K` is
    `T * U.mantissa * rate.mantissa * 10^(K - L - U.scale - rate.scale)`.
    `K >= b_i + U.scale + rate.scale` for every option line of the
    evaluation (`set_terms`'s own bound on `K`). When the evaluation's own
    `L_E` is below `L`, the exponent can be negative; `T` is then a
    multiple of `10^(L - L_E)` over that evaluation's lines, so the
    division is exact.
  - The bound `A`'s `|q| m U` part is kept the same way, from `|q_i| m_i`.
- The linear spread floor's sums: `net` and `gross` over the linear
  position lines, and the resting linear buys' and sells' notionals kept
  apart. `against` follows from `net`'s sign in O(1).
- `D`, per (instrument, side) group (section 4.4).

Per evaluation, from these stored values, in O(1) beyond the `n` points:

- `K`: from a count per scale value, kept apart for position lines and for
  order contributions.
- `A`: from the line and order bound terms. The option lines'
  `|q| m U` part is factorized like `F`.
- The divisibility test of the linear floor (`spread * rate` divisible by
  `10^rate_scale` at that evaluation's `K`).

### 4.4 `D` and its allocation order

`collateral_losses` walks the orders in the order given. For an option
order, it allocates the closing part from `room[(instrument, side)]`,
which starts at the closable contracts of the position it is given. So
`d_o` depends on:

- that position;
- the orders before it in the same (instrument, side) group;
- the instrument's mark `m`.

The record keeps `D` per group, in `check_pm`'s order. That order is the
`resting` slice as the book store returns it, filtered to the account
and to non-spot, with the replaced order removed. The candidate order
comes last.

A position change, a mark change or an order change on the instrument
recomputes that group's `D`: O(orders in the group).

- E2 and E4 read the groups as stored, E4 with the candidate appended.
- E3 recomputes the candidate's group against `after`.
- `d` for the reducing test is the candidate alone against `held`.

## 5. Answering an evaluation

1. **The domain, first.** The incremental path answers an evaluation only
   where today's `set_terms` would answer that exact evaluation.

   It computes that evaluation's `K`, `A`, its validation count and its
   divisibility from stored values. It answers only when every condition
   `set_terms` checks holds for that evaluation's own lines and orders:

   - every line passes its validation (multiplier, mark and `U`
     positive, complete dense values for an option);
   - every order has non-zero contracts and a limit above zero (linear)
     or at least zero (option);
   - `K <= 28`;
   - `A < 2^96`;
   - the linear floor is divisible.

   E1 has no order lines and uses the position lines' `K` and `A` only.
   Using the superset's `K` for E1 would be safe for `K` and `A` (it only
   rejects more), but not for the divisibility test, so each evaluation
   uses its own. Where the domain fails, the evaluation takes today's
   path: `legs`, `set_terms`, and margin-rs.

2. **The terms, at that evaluation's `K`.** Stored integers are at `K*`.

   - When `K <= K*`, they are divided down by `10^(K* - K)`. Each term at
     `K*` is the term at `K` times that power, so the division is exact.
   - When `K > K*`, they are multiplied up by `10^(K - K*)`, with checked
     arithmetic. This happens when a candidate on a new instrument brings
     a larger scale through its values, its mark or its limit. It is
     exact, and bounded by the evaluation's `A < 2^96`, which step 1 has
     checked.

   The terms are then:

   - **E1:** `S = max(0, max_s P[s])`, `F` and `G` without orders, per set.
   - **E2:** `S = max(0, max_s (P[s] + O[s]))`, `F` and `G` with the
     resting orders, and the groups' `D`.
   - **E3:** E2's sums with the candidate's line moved by the fill, the
     line's `full` flag re-derived, its `short` and its `net` and `gross`
     contributions moved, and its group's `D` against `after`.
   - **E4:** E2's sums plus the candidate's order term `o[s]`, its sells,
     its notional (into `gross`, and into `against` when it opposes
     `net`), and its group's `D` with it appended last.

3. **The end formulas, exactly as section 2 gives them.** E1 rounds
   `S + F + G` per set to the cash scale. E2 and E3 compare unrounded
   `Decimal`s, converted from `K` as `set_terms` does. E4 rounds
   `max(D, S) + F + G` once.

Cost per evaluation: O(n) for the scenario maxima, plus O(1) for the
floors and the domain, plus the candidate's group for `D`. That replaces
O(lines × n) plus the `legs` conversions.

### 5.1 Errors

The same errors, in the same order:

- `legs` fails on the first line, in `BTreeMap` order of instrument id,
  with an unknown spec (`PmError::Ledger`) or a missing mark
  (`PmError::MissingMark`);
- `collateral_losses` fails on the first order, in order;
- `PmError::Range` on an overflow.

The record keeps, per account, the lowest instrument id with no mark and
any unknown spec, so it raises the same error first. Simplest: when such
an id exists, the evaluation takes today's path, which raises it.

### 5.2 Leaving and re-entering the domain

A record whose superset leaves the domain is dropped:

- `K* > 28`;
- an overflow of a stored sum at `K*`;
- a line that fails its validation.

While there is no record, every evaluation takes today's path. The record
is rebuilt from scratch, through `legs`, when the account's inputs are
back inside the domain. It is never updated across the edge.

## 6. Correctness

- **Same integers.** Every stored value is the term `set_terms` forms for
  that line or order. The sums are exact `i128` below the bound, and their
  order does not change them. Division by `10^(K* - K)` is exact, and so
  is multiplication by `10^(K - K*)`.
- **Checked arithmetic.** Every stored update and every rescale uses
  checked `i128`. An `Err` drops the record (section 5.2), and the
  evaluation takes today's path.
- **Scales as given.** `set_terms` reads the scales of the mark, index,
  limit and value `Decimal`s as they come, without normalizing them, and
  its `K` and domain depend on them. So the record does not normalize
  either: it keeps the same scales.
  - `K*` only grows while a record lives, up to the cap of 28, and is not
    lowered on a removal. Lowering it would only save a rescale.
  - Each evaluation's own `K` is still exact, through the scale counts.
  - The remeasure counts the rescales of `K*` per simulated minute.
- **Debug and tests: a full recompute for each evaluation.**
  - In debug builds (every `make ci` test; not the release `make gate`
    runs), each of E1 to E4 is also computed
    through today's path (`legs` and `set_terms`, which itself is compared
    with margin-rs in debug).
  - The two are asserted equal term by term: `S`, `F`, `G`, `D`, `d` for
    the reducing test, and the end value (E1's two figures, E2 and E3's
    unrounded values and the boolean, E4's figure). The errors are
    compared too.
  - The record's lines are compared with a fresh `legs()`, and its
    versions with the inputs'.
  - Release takes the incremental answer only.
- **A property test.** Random sequences over several accounts and
  instruments are checked against the full recompute at every step: E1 to
  E4, with a random candidate order, including a replace.

  The steps mix:

  - accepts, cancels, replaces, partial and full fills;
  - mark and dense value changes, index changes;
  - listings and expiries.

  They are steered to cross:

  - a position's sign (`full`, closable contracts);
  - `net`'s sign;
  - a growth and a fall of `K`, and a growth of `K*`;
  - a candidate on a new line with a larger scale (`K > K*`);
  - each domain condition of section 5 step 1, so the account drops its
    record and rebuilds it;
  - a missing mark.
- **Goldens.** B4, R-M3, R-FULL and every pinned hash are unchanged. The
  release comparison of `docs/ci.md` (fast off against fast on) keeps
  running.

## 7. Cost of the updates

| Mutation | Work |
|---|---|
| an order accepted, cancelled, replaced or filled | its line's `O` vector, `sells`, notionals, scale counts, its group's `D`: O(n + group) |
| a position change (fill, liquidation, ADL close, expiry) | its line's `P` contribution, `full`, `short`, `net` and `gross`, its groups' `D`: O(n + groups) |
| an option's mark and dense values (one step) | in every holder: the line's `X_s`, `x0`, `P` and `O` contributions, `max_scale`, its groups' `D`: O(holders × (2n + group)) |
| a linear mark | in every holder: the line's values `m (1 + x)`, `P` and `O`, `net` and `gross`, `D`: same order |
| the index | O(1) per account: the factorized `F` and `A`, and `K` through `U`'s scale |
| a listing | nothing until a line exists |

The holders index is a `BTreeMap` from instrument to the accounts with a
line on it.

Per simulated minute that is 38,400 option scenario updates, a few
holders each, 30 points over both sets. That comes to low millions of
`i128` operations: milliseconds.

Memory: about 420 KB for a market maker with 640 lines and their orders
at 30 points. Small.

## 8. Expected gain, and the reading for k

Removed per check, from the shares of section 1:

- `admission_exact`: 53%;
- the collateral view's `set_terms`: 9%;
- the collateral view's `legs`: 4%.

That is about 67% of the 109 s, about 73 s. What remains:

- the ledger's `collateral_view` in E1 (about 8.5%);
- the memo and the rest of `check` (about 7%);
- the reference engine (about 4%);
- the rest of the venue, the books and the agents (about 13%);
- the updates of section 7, milliseconds.

The estimate is about 36 s of wall time per simulated minute, or 35 to
40 s. That revises down the 20 to 30 s of revision 1, which wrongly
removed the ledger's view work and the collateral view's other parts.

Read as a pace: one simulated minute in about 36 wall seconds is a
sustained maximum of about k = 1.5 to 1.7 for full R-M4, AFAP, release, on
the M4 with nothing else running. That would run a live R-M4 at k = 1 with
a margin of about 1.5 times. It is an estimate from the sampled shares,
and is not claimed until `RFullConfig::rm4(7, 1)` is remeasured with the
same probe, before the MR is merged. A larger listing keeps the
per-admission cost flat, but grows the mark updates with the holders per
option.

## 9. Scope

- No output, tape, golden or manifest change. This holds only with the
  per-evaluation domain of section 5 step 1 and the errors of section 5.1:
  the record is then a cache of exact integers kept by the gate, never
  recorded or hashed. The determinism argument is unchanged: the record
  is a function of the committed state in seq order.
- The full path stays the reference, and is the answer outside the
  domain.
- Out of scope: other margin rules, the liquidation engine's own figures
  (they could read the same record later, as a separate change), the
  ledger's collateral view, and making the reference engine's marks
  incremental.

## 10. Delivery

The implementation follows in reviewable steps. Each step is hash-neutral:
the goldens are unchanged, and `make ci` and `make gate` are green.

1. **The record and its hooks, with the oracle on.** The `AccountPm`
   record is built and updated at the mutation points of section 3. In
   debug builds it is checked against a fresh `legs()` and
   against today's terms. No evaluation reads it yet.
2. **E1 switched over.** The collateral view's two figures come from the
   record, with the oracle comparing each answer.
3. **E2 and E3 switched over.** The reducing test reads the record. The
   oracle adds the end values: the unrounded `before` and `filled` and the
   boolean `d + filled <= before`, with E3's `d` the candidate alone
   against `held`, unclamped.
4. **E4 switched over.** The admission bound reads the record. The oracle
   adds the end value: the figure in cash quanta.
5. **The remeasure.** `RFullConfig::rm4(7, 1)` with the same probe, with
   the rescales counted, and the measured k.
