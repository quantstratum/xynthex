# ADR 0018: admission aggregates and the N threshold

Status: accepted (design slice XM6-04 of `docs/plan/x-m6.md`, applying
D7; measured in XM6-16 on 2026-11-19 on `linux-ref` and 2026-11-21 on the M4). It supersedes ADR 0007: N is
0.5 (section "Measurement (XM6-16)"). A choice marked **(new)** is introduced here; every
other statement cites its source.

## Context

- ADR 0007 ("Bottleneck and remedy"): B4 is below 1 on x86_64 (median
  0.682 at `8978ed4`, 0.655 at `b650b85`); a profile of a 1 minute base
  run on linux-ref puts 63 % of self time in named admission functions
  (`risk::Gate::check`, the ledger memo lookups, `Ledger::pre_trade`,
  B-tree walks keyed by instrument, `collateral_view`, `margins`). The
  proposed remedy is aggregates of the reservation and margin terms per
  account and instrument, with the same exact results.
- bench-1 section 12 (XM3-18b): the memo removed the repeated arithmetic,
  but "the admission loop is still linear in the account's resting
  orders (a memo lookup per order)". The B4 options maker rests about
  1,280 orders (ADR 0007).
- B4 runs the M2 rule: `RFullConfig::b4` sets `margin_rule:
  MarginRule::M2` (`crates/xynthex-scenarios/src/rfull.rs:335`). The
  scenario rule `xynthex-scenario-pm/1` already has its incremental
  record (`docs/design/margin-incremental.md`, the `AccountPm` record),
  and is out of scope here.
- `vision.md:163`: "The full set runs below real time on the x86_64
  reference host until the admission remedy of ADR 0007 lands; N is
  then measured again."

## Where the M2 check is linear today

`Gate::check` (`crates/xynthex-core/src/risk.rs:270`) under
`MarginRule::M2`, for one order of account `a`:

1. **`own`.** Its caller walks the whole order table and copies the
   orders of `a` (`LedgeredExchange`, `risk.rs:1003` to `1009`), and the
   check filters them again (line 280): linear in the resting orders of
   the venue, then of the account.
2. **`reserved`.** For each own cash-funded buy (spot, or an option buy
   with no short to buy back, `Gate::cash_funded`), `order_cash` plus
   `max_fee` at the current index (lines 297 to 315).
3. **`reducing` and `filled`.** For each own margined order that is not
   cash funded: the room test on the order's instrument, and an
   `OrderRisk` pushed to `filled` (lines 383 to 407).
4. **`Ledger::pre_trade`** (`ledger/collateral.rs:401`): the reducing
   test; then a fold over `filled` and the order that adds each order's
   signed size to a copy of the account's positions and its fill cash to
   collateral (lines 427 to 442); then, per instrument whose position
   changed, the value change at the mark (lines 443 to 457); then
   `margins` over every position of the copy.

Steps 1 to 3 and the fold of step 4 are linear in the account's resting
orders; the value and margin passes of step 4 are linear in the
instruments the account has a position or an order on. For the options
maker, with one order a side on each series, both are of the order of
its 1,280 orders.

## Decision

### 1. The order index and the aggregates (D7)

**(new)** A record `AccountM2` per account under `MarginRule::M2`, kept
by the gate beside the per account `AccountPm` of the scenario rule, and
like it a cache of exact integers: never recorded, never hashed, a
function of the committed state in `seq` order.

**The order index.** Per (account, instrument), the resting orders of
that account on that instrument in `OrderId` order, the order
`OrderTable::iter` gives today (`crates/xynthex-core/src/orders.rs:176`,
a `BTreeMap` by `OrderId`), fed from the order table's journal (section
2). Under M2 it replaces the walk over the whole table at
`risk.rs:1003` to `1009` and the filter at `risk.rs:280`: both go away.
The greedy room walk of `red_i` below (`risk.rs:395` to `403`) runs over
the line's opposite side orders in that order, so it needs the index.

**Per line** (an instrument with a resting order or a position of `a`):

- `buy_i`, `sell_i`: the contracts (`leaves`) of the resting margined
  orders that are not cash funded, per side, and `cash_buy_i`,
  `cash_sell_i`, the sums of their `order_cash(i, limit, leaves)`.
- `rbuy_i`: the `order_cash` sum of the resting cash-funded buys, and
  `fee_i`, the sum of their `max_fee(i, limit, leaves, index)`, with the
  index it was summed at.
- `red_i`: the resting reducing contracts, the greedy room walk of
  step 3 over the index's opposite side orders of the line.
- `q_i`, the position, and, with the mark it was computed at: `dv_i`,
  the line's change in the fold of step 4 (`value(new_i) -
  value(old_i)`, options on `min(q, 0)`, minus `cash_buy_i` plus
  `cash_sell_i` for a non-spot line), and `im_i`, the M2 initial margin
  of the line's filled position `new_i = q_i + buy_i - sell_i`, rounded
  up once (ADR 0009, "Margin rounding"; `Ledger::margins`), computed with
  the index it was computed at; and `mm_i`, the line's maintenance
  margin, whose only reader is the domain check of section 4
  (`Ledger::margins` sums `mm` too, `ledger/collateral.rs:290`, and
  nothing validates `mm_rate <= im_rate`).

**Per account**, the sums over lines: `RES = sum(rbuy_i + fee_i)` (the
`reserved` of step 2), `DV = sum dv_i` and `IM = sum im_i` (the `im` of
`pre_trade` over the filled positions).

**Amendment (`xynthex-m2/2`):** When `MarginRule::M2V2`, `MarginRule::M2V3` or `MarginRule::M2V4` (whose admission of an order that is not risk-reducing is the same) is selected,
`AccountM2` keeps the same structure and `ABS < 2^126` domain guard, but
each line computes `im_i = max(im(q_i), im(q_i + buy_i), im(q_i - sell_i))`
and `dv_i = -line_loss_i` (where `line_loss_i` sums per-order losses
`max(0, d_o)` without offsetting opposite sides, plus the short-option
flip bound when `q_i < 0` and `buy_i > |q_i|`), adding every per-order
intermediate term and evaluated extreme `(im, mm)` to `abs_i` so
`bound < 2^126` still guarantees exact parity with `pre_trade_figures_v2`.

**Amendment (`xynthex-m2/4`, QA N32):** a risk-reducing order also needs
its loss against the mark to fit what the account can pay. The aggregates
answer it only when no loss is at stake (a limit at the mark or better) or
when a sufficient test on the sums they hold passes; otherwise `answer`
gives none and the full path decides, which walks the account's resting
orders once. An ordinary close stays O(1), and the property test of
section 5 covers the rule.

The margin rates (`MarginParams`) are fixed per run: the gate is built
with them once (`Gate::new(margin, ..)`, `risk.rs:119`) and the run
never changes them; fee schedules and specs are static after listing.

### 2. Update rules, by store write

The record changes only at writes to the stores it reads. Each write
updates the lines it names, subtracting a line's old terms from the sums
before adding its new ones. The stores journal their writes, as in
`margin-incremental.md` section 3, and the gate drains the journals
before a check reads the record.

| Store write | Lines updated |
|---|---|
| order table: insert of a resting order | its line: the index, the side's contracts and cash, or `rbuy` and `fee` if cash funded, `red`, `dv`, `im` |
| order table: remove | its line, the same terms subtracted |
| order table: entry change (`leaves` after a partial fill, a replace in place) | its line, old entry out, new entry in |
| position write (any change of `q_i`) | its line: `q_i`, `dv`, `im`, and the cash-funded class of its buys, recomputed (an option buy changes class when `q_i` crosses 0, `Gate::cash_funded`) |
| mark write of `i` | none at the write: O(1) (below) |
| index write | none at the write: O(1) (below) |

**Marks and the index: write counters (new).** The gate keeps one
write counter for the index and one for the mark store (or reads the
venue's mark report, `margin-incremental.md` section 3), each
incremented by a write. The record keeps the two counters of its last
sync, and each line keeps the mark its `dv_i`, `im_i` and `mm_i` were
computed at and the index its `fee_i`, `im_i` and `mm_i` were computed
at. A check whose counters equal the current ones compares nothing.
Otherwise it walks its lines once, recomputes the lines whose mark or
index differs, retries a line that failed for a missing mark once a
mark write has happened, and stores the current counters. So a mark or index
write costs O(1), and a check after it pays one walk of its account's
lines.

**As illustration only**, the outputs that cause those writes for an
account `a`: `Accepted` (insert), `Replaced` (entry change, or remove
and insert), every `Fill` with `a` on either side (entry change or
remove, and a position write), taker fills of `a`'s orders that never
rested included (a position write only), `AdlClose`, settlement,
exercise and expiry (position writes), and `Cancelled` for each of the
ten `CancelReason` values (`crates/xynthex-core/src/outputs.rs:127` to
`153`): `Requested`, `IocRemainder`, `EngineAbort`, `ResidualRefused`,
`SelfTradePrevention`, `MassCancel`, `Liquidation`, `AutoDeleverage`,
`ReplaceRejected` and `SessionClose` (each a remove; an IOC remainder
or an engine abort removes nothing that rested, and is then no write).

**Build and re-entry (new).** A record is built from scratch, from the
order index and the ledger, at the account's first check; state that
exists at the start of the run (endowments, listed instruments, orders
of the initial config) is read then. A line outside the domain of
section 4 is marked "does not answer" (coordinator decision): a check
that reads such a line takes the full path, and the record is not
dropped. The line is rebuilt only after a store write that touches the
account; it is never updated across the edge, as
`margin-incremental.md` 5.2 says for `AccountPm`.

### 3. Answering a check

With the record synced (the journals drained, the changed lines of
section 2 recomputed), the check of section "Where the M2 check is
linear today" becomes:

- step 1 reads the record and the order index, not the order table;
  XM6-15 replaces the walk over the whole table at `risk.rs:1003` with
  the per account order index (accepted 2026-11-18);
- step 2 is `RES` plus the order's own cost if it is cash funded;
- step 3 is `red_i` of the order's line;
- step 4: `collateral' = view.collateral + DV + (the order's line delta
  against its stored terms)`, `im' = IM - im_i + im(line with the order)`,
  then the comparison `collateral' - max_fee >= im'` and the verdict
  exactly as `pre_trade` gives it.

**A replace** is checked as the order it becomes, without its old shape
(`risk.rs`, module doc). The check forms the replaced order's line
without that order (its contracts, cash, `rbuy` and `fee` taken out,
and the `red` walk skipping it) and adjusts `RES`, `DV` and `IM` by that
line's delta, as `Records.replacing` does for `AccountPm`
(`risk.rs:377` to `380`); the record itself is not changed by the check.

**Cost.** Amortised, not constant: a check whose sync counters are
current costs O(the orders of the order's own line); one after a mark or
index write costs one walk of the account's lines plus the recomputed
lines. The first check after an index change recomputes
every option line and every line with a cash-funded buy of the account,
about 1,280 lines for the B4 options maker; the checks after it, until
the next index or mark write, cost O(the order's line).

The verdict is the same value in every case, the error ones included:
an error the full path would give (unknown instrument, a missing mark)
is given by the full path, because the record does not answer then
(section 4).

**The E1 view stays linear.** The collateral view the check starts from
(`pm_view`, then `Ledger::collateral_view` over `account_positions`) is
not in the record: it is linear in the account's positions. In the
ADR 0007 profile it is `collateral_view` 2.8 % and `margins` 2.8 % of
self time, beside the 63 % in named admission functions; it is out of
scope here.

**Amendment (2027-01-01): what a line keeps.** The table of section 2
says "old entry out, new entry in", and the record did not do it: a
written line was priced again over all its orders at the next check, so
each replace of a ladder cost its depth. A line now keeps, beside its
sums, the part each resting order adds to them: its class (cash funded,
spot or margined), side, contracts, `order_cash`, fee and loss.

- A write takes the order's old part out of the sums, and only the
  orders written since the last check are priced at the next one.
- The parts hold at one mark, one index and one class of the line (an
  option buy changes class when `q_i` crosses 0). When one of them
  changes, the line is priced again over all its orders, once.
- A replace is answered from the line's sums without its own part. The
  greedy walk of `red_i` stays, over the contracts the line keeps.
- The sums are exact integers, so taking a part out gives what the line
  would have without it. A sum that leaves its type drops the line's
  parts, and the line is priced again or does not answer, as before.
- A check by the full path reads the orders of its account by the order
  index, not the whole table.

The test of section 5 also runs over ladders of 200 orders a side, moved,
filled, cancelled and marked with several writes between two checks, and
compares the sums with those of a walk over every order. In a build with
debug assertions every answer is compared with that walk.

### 4. Domain and errors

The record answers a check only when both hold **(new)**. The first
is a condition on the whole record: outside it, the check takes the
full path for the account, and the record is kept. The second is per
line, with the rule of section 2 for a line that does not answer.

- `ABS < 2^126`, with
  `ABS = |view.collateral| + RES + sum_i (cash_buy_i + cash_sell_i +
  |value(new_i)| + |value(old_i)| + im_i + mm_i)`, plus, formed per
  check, the order's own cash, fee, `max_fee` and the reserved amount it
  adds. The order's own line enters as the check forms it: with the
  order, and without a replaced one (section 3);
- for every line the check reads, `|q_i| + buy_i + sell_i + qty <=
  i64::MAX`, with `qty` the order's contracts on its own line and 0
  elsewhere.

Then no partial sum of the full path's fold, in any order, leaves
`i128`, so the full path cannot overflow where the record does not, and
both give the same sum. Otherwise, and for every error, the check runs
the full path of today, which stays the reference. Each such fallback
increments a counter in the run's diag output (accepted 2026-11-18), so
a run shows how often the record did not answer; the counter is
diagnostic only and enters no hash.

### 5. Property test (new)

The test is new: the existing ledger test
`memoised_admission_equals_the_full_recomputation`
(`crates/xynthex-core/tests/ledger.rs:949`) compares memoised ledger
terms and does not cover the record. The test is added to the existing
`crates/xynthex-core/tests/admission.rs`. It drives `LedgeredExchange`
over random sequences of inputs (new orders, cancels, replaces,
crossing orders that fill partly and fully on both sides and take
positions through zero, IOC orders, mark and index changes, ADL closes,
expiries and liquidation phase 1 cancels) on futures, perps, options and
spot, and compares each `Gate::check` verdict, with the record on and
with it off (the full path), and each sum (`RES`, `DV`, `IM`) with the
full recomputation. In debug builds (every `make ci` test) each answer
is also compared with the full path, as the `AccountPm` oracle does
(`margin-incremental.md` section 6). XM6-15 runs the comparison on every
input of R-M2 and R-FULL and shows every golden keeps its output hash.

### 6. The threshold, declared before measuring

**(new, D7)** The remedy passes when the **B4 median is at least 1.0 on
the x86_64 reference host** (`linux-ref`). At 1.0 the full set runs in real
time on the slower host, which closes the gap `vision.md:163` records.
By CORE 14 (`core-sequencer.md` section 14) the new N is 0.5 times the
median on the slower host, rounded down on the 1-2-5 series: 0.5 for any
median from 1.0 up to below 2.0.

If the median is below 1.0, ADR 0007 and N = 0.2 stay; XM6-16 records
the figure, names the next bottleneck from a new profile, and the exit
gate item 4 of the X-M6 plan is not met.

### 7. B4 protocol on both hosts

As ADR 0007 "Measurement", with nothing changed but the commit:

- `bench/b4-reference.sh`, release build, toolchain from
  `rust-toolchain.toml`, the committed `Cargo.lock`, seed 7, 5 rounds,
  median with p10 and p90, the full B4 (5 minutes of warm-up, 1 measured
  hour).
- linux-ref pinned with `taskset -c 2` and governor `performance`; the M4
  (`m4-host`, runner `m4-runner`) unpinned.
- The host load record of XM3-21: the per-minute load and busiest
  processes (`SAMPLE_SECONDS` 60) on both hosts, and per round the
  minutes with other jobs, as the tables of ADR 0007. A round is
  reported as loaded by the rule of ADR 0007; it is not discarded.
- The input and output hashes of every round equal those of ADR 0007
  (`23442e19...` and `32ff4227...`) unless an output change of X-M6 moved
  them, in which case the MR names that change.
- XM6-16 runs it on the merged XM6-15 code and supersedes ADR 0007; the
  gate evidence is the rerun at the exit commit in XM6-21 (X-M6 plan
  section 6 item 4).

## Measurement (XM6-16)

2026-11-19 (`linux-ref`) and 2026-11-21 (M4), by section 7 at `7e02fef` (main after XM6-15). Raw output:
`bench/results/x86_64-linux-linux-ref-2026-11-19-b4-7e02fef.md` and
`bench/results/aarch64-macos-m4max-2026-11-21-b4-7e02fef.md`.

| Host | Rounds quiet | Load, mean / max | N median (p10, p90) | Admission counters (round 0) |
|---|---|---|---|---|
| `linux-ref`, `taskset -c 2` | 4 (round 4: 1 busy minute) of 5 | 1.10 / 3.92 | 1.444 (1.442, 1.444) | answered 4,551,289, fallbacks 0, deferred 152,599, builds 58 |
| M4, unpinned | 4 (round 0: 7 busy minutes, Spotlight indexing) of 5 | 3.68 / 20.22 | 2.882 (2.879, 2.882) | answered 4,551,289, fallbacks 0, deferred 152,599, builds 58 |

- **Hashes.** On `linux-ref` all 5 rounds gave input `23442e19...` and output `32ff4227...`, equal to ADR 0007: no output change; the counts are those of ADR 0007 (351,368 accepted, 3,660 rejected, 353,128 fills, 3,901 requotes, none late); peak RSS 178 to 180 MiB. On the M4 (2026-11-21, same commit) all 5 rounds gave the same two hashes and the same counts and admission counters as `linux-ref`; peak RSS 234 MiB. The M4 round 0 overlaps 7 minutes of Spotlight indexing (1 minute load up to 20.22) and gave 2.879, 0.003 below the median of the four quiet rounds (2.882), more than their spread (2.881 to 2.883); the median of 5 equals that of the quiet four, so the figure stands without a rerun.
- **Threshold.** 1.444 against 1.0: met (0.655 at `b650b85`, 2.2 times faster).
- **N.** 0.5 x 1.444 = 0.722, rounded down on the 1-2-5 series:
  N = 0.5.
- **Nightly baseline (XM3-21).** `B4_BASELINE` moves from 1.561 to
  2.882 in `.gitlab-ci.yml` and `docs/ci.md`.

## Alternatives considered

- **Per instrument aggregates only.** They remove the per-order loop but
  leave the per-line passes, and the options maker has one order a side
  per series, so the cost stays of the order of its orders. Hence the
  per account sums.
- **Extending `AccountPm` to the M2 rule.** That record keeps scenario
  vectors per set; M2 needs none of them, and sharing would tie two
  rules' invariants together.
- **Fewer strikes, a cheaper replica scheme, UP-8.** ADR 0007 rules them
  out: they do not touch the measured cost or change vision 2's set.

## Consequences

- No output, tape, golden or manifest change (section 3, section 4).
- XM6-15 implements sections 1 to 5; XM6-16 measures by section 7 and
  amends vision section 8 and the XM3-21 regression baselines.
- Out of scope: the scenario rule (already incremental), the
  liquidation engine's own figures, and the collateral view of E1, which
  the ledger computes per account.
