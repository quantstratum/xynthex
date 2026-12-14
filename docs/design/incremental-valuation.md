# Incremental account valuation under M2 (XM8-22)

Status: approved; steps 1 and 2 and the warming of step 3 are implemented
(`crates/xynthex-core/src/valuation.rs`), with the property test and the
seeded run hash; section 7 records the timing. The finer invalidation
(section 8, question 2) and the scenario rule (question 4) are not part
of it. Section 8 records the review's answers.

Inputs:

- `Ledger::collateral_view` and `Ledger::margins` (`ledger/collateral.rs`);
- `risk::Gate`'s evaluation site `pm_view` and `verdict` (`risk.rs`);
- the change journals of `dirty.rs` and `Ledger::take_dirty_positions`;
- `docs/design/margin-incremental.md`, the scenario rule's records, whose
  sync and oracle this note reuses;
- the XM8-18 profiles of the seeded deployment run (section 1).

## 1. Why

The deployment runs R-FULL under the M2 rule at real time speed. Every
admitted order reads the ordering account's collateral view (E1 in
`margin-incremental.md`): `pm_view` calls `collateral_view_from`, which
calls `Ledger::collateral_view`. Under M2 nothing answers E1 from a
record; the view folds every open position of the account, each time:

- futures and perpetuals: `upnl` at the mark;
- options: `value` at the mark (equity, and collateral when short);
- every position: `position_margin` (IM and MM), through the memo.

XM8-18 removed the scan over all accounts' positions
(`account_positions` reads one key range). What is left grows with the
positions of the ordering account. The market makers quote most of the
B4 listing and hold positions in more instruments as the run goes on, so
the cost per order rises through the run.

The seeded run (k = 1000, seed 10500822933213174052, 1200 s, 1,457,451
inputs), after the XM8-18 range fix, as shares of the driver thread from
simulated minute 5 on:

| Where | Share |
|---|---|
| `Memo::value` and its B-tree lookups | 33 to 37% |
| `collateral_view` itself | 5 to 8% |
| `margins` and `Memo::margin` | 4 to 6% |
| Decimal and wide integer arithmetic under them | about 10% |

About half of the driver's time is the E1 fold. Its cost per simulated
second reached 0.79 to 0.92 wall s in the last minutes, against 1.0 for
real time: under 10% margin, and less on a loaded host. The live runs on
the deployment host showed the matching lag build up before XM8-18.

## 2. What the view is made of

For one account at one set of published prices, the view is:

```
cash, xyz                    ledger balances (read directly, O(1))
xyz_value  = round(xyz * base_quantum * index)
equity     = cash + xyz_value + sum_p E(p)
collateral = cash + sum_p C(p)
im         = sum_p IM(p)
mm         = sum_p MM(p)
state      = AccountState::of(cash, equity, collateral, mm, previous)
```

where, for each open position `p` (instrument `i`, lots `q`):

| Kind | E(p) | C(p) | IM(p), MM(p) |
|---|---|---|---|
| spot | 0 | 0 | 0, 0 |
| future, perpetual | `upnl(q, cost, mark_i)` | same | `rate * |q| * mark_i`, rounded up |
| option | `value(q, mark_i)` | the value if `q < 0`, else 0 | 0 if `q >= 0`; else the option formula on `index`, rounded up |

Each term is rounded to cash quanta on its own (ECON 2.2 rule 6), and the
sums are exact `i128` additions. That is the property the design relies
on: a sum of exact integers does not depend on the order of the terms or
on how it is split, so a cached partial sum plus the changed terms equals
the fold.

Each term depends only on:

1. the position (`q`, and the cost basis for `upnl`);
2. the instrument's mark (futures, perpetuals, options);
3. the index (short options' margin; `xyz_value`);
4. `MarginParams` (fixed for a run).

## 3. What is cached per account

One record per account that has been viewed:

```rust
struct Record {
    /// The prices the terms were taken at (section 4.2).
    mark_writes: u128,
    index: Decimal,
    /// Per open position: its terms.
    terms: BTreeMap<InstrumentId, PositionTerms>,
    /// The sums of `terms`.
    sums: PositionTerms,
    /// Positions written since (section 4.1).
    dirty: BTreeSet<InstrumentId>,
}

struct PositionTerms { equity: i128, collateral: i128, im: i128, mm: i128 }
```

The records live in the gate next to the M2 aggregates (`gate.m2`) and
the scenario records (`gate.pm`), in a `RefCell`, outside the state:

- like the journals, two record sets compare equal and nothing encodes
  them, so no output, tape row or hash sees them;
- a cloned gate copies the records, as it copies the M2 aggregates; the
  cloned ledger copies its journal's marks, so the two stay in step.

`cash`, `xyz`, `xyz_value` and `state` are not cached: they are O(1) and
`state` depends on `previous`, which the gate already keeps.

## 4. What invalidates it

### 4.1 Position changes

Every write to a position goes through `Journaled` (`dirty.rs`), so
`take_dirty_positions` lists each `(account, instrument)` written since
the last sync, whatever wrote it:

- a fill (`LedgerInput::Fill`), including the liquidation engine's
  orders, which trade on the books;
- an ADL close (`LedgerInput::Adl`), which moves positions between the
  bankrupt account and its counterparties;
- a settlement at expiry (`LedgerInput::Settle`), which closes every
  position of the instrument;
- the release of an expired instrument's flat positions;
- funding (`CcpFlows`) moves cash only; it writes no position. If a
  future change makes funding touch the cost basis, the journal still
  marks it.

The sync already exists: `pm_sync` takes the dirty positions once per
evaluation and hands them to `m2.note` and `pm.sync`. The valuation
records join that call, lazily: each dirty key of an account that has a
record is added to the record's dirty set, and nothing is recomputed
there. At the account's next read, if the epoch is still the record's,
each dirty position's terms are recomputed at the then current prices
and the sums adjusted (subtract the old terms, add the new, drop the
entry if the position is closed); if the epoch moved, the rebuild
replaces the record and its dirty set with it. The cost is O(changed
positions) per read.

Cash changes (fills, fees, funding, settlement cash, transfers) need no
hook: cash is read from the ledger at each view.

### 4.2 Price changes

The terms depend on the published mark of each held instrument and on
the index. Those change only when the reference engine publishes: the
`Index`, `Marks` and option mark steps, at most once per instrument per
interval (1 s in the deployment). Between two publications the gate sees
on the order of a thousand inputs.

The price epoch is the pair of:

- the gate's count of mark writes: the venue already reports every write
  of a published mark to the gate (`Gate::mark_changed`, from
  `record_marks` at the Marks step and at a listing's seed marks) and
  every removal (`Gate::remove_scenarios`, at an expiry's release), for
  the M2 aggregates; the records count the same calls;
- the index value itself, compared exactly at each read.

Neither is state; they only say "the published prices may differ from
those the record was taken at". Comparing the index by value instead of
counting its publications is as coarse (an unchanged index keeps the
records) and needs no hook in the Index step.

At a view:

- if `rec.epoch == epoch`, the sums answer as they are (after 4.1's
  position deltas);
- otherwise the record is rebuilt: one fold over the account's positions
  at the current prices, as today, and `rec.epoch = epoch`.

So an account pays the full fold at most once per epoch, on its first
view in that epoch, and O(changed positions) on every later view.

A finer variant keys each term by the mark and index it used and, on a
new epoch, recomputes only the positions whose instrument's mark (or the
index, for short options) actually changed. Whether that pays off is an
open question (section 8); the first step keeps the whole-record
rebuild, which is simpler and already removes the per-order fold.

### 4.3 Other invalidations

| Event | Effect |
|---|---|
| a new listing | none: no position holds the instrument yet |
| a halt or status change | none: the view does not read the status |
| other `MarginParams` at a read | every record is cleared, as the ledger's memo clears its table |
| margin rule change | none in a run (the rule is fixed per run) |
| a clone of the venue | the records are copied with the gate, as the journal is with the ledger |

## 5. Where it is read

`pm_view` is the one evaluation site for E1. Under M2 it calls
`collateral_view_from` with `record = None` today. The change:

1. `pm_sync` also feeds the valuation records the dirty positions;
2. under M2 (and only when the fast path and the M2 admission aggregates
   are on: the venue turns the aggregates on, and its host reports every
   mark write; a bare gate keeps the fold), `pm_view` asks the record for `(equity, collateral, im, mm)`
   and builds the `CollateralView` from them, the balances and `state`;
3. the venue's own `Collateral` step (the published views of every
   account, once per interval) may use the same records; it already
   rebuilds every account once per interval, so it costs the same either
   way, and it then leaves each record fresh for the epoch.

The scenario rule keeps its records: its E1 terms (`set_terms`) are not
these. Only the cash, equity and collateral part of `collateral_view` is
shared; the scenario path may later read that part from the same record.

## 6. Why the output hash stays identical

The records change how the view is computed, never what it is:

1. each term is the same function, with the same rounding, of the same
   inputs (position, mark, index, params) as in the fold;
2. the sums are exact `i128` additions and subtractions of those terms,
   so they equal the fold's sums whatever the order;
3. a record is only used when its epoch is the current one and every
   dirty position of the account has been applied, so its inputs are the
   fold's inputs;
4. nothing outside the gate reads the records, so no output, tape row or
   snapshot can depend on whether one was warm.

One edge differs in principle: the fold reports the first arithmetic
error it meets (an overflow in `add`, a missing mark), in instrument
order. A record that rebuilt earlier would meet the same error at its
rebuild, and a delta at its position; the error is the same kind, and the
gate treats any error the same (the view fails, the order is refused with
the same reason). In the code a record that meets an error on a term is
dropped and the fold answers, so the error is the fold's own; the debug
oracle (below) compares every answer a record gives, which includes the
errors of the view's last step (the XYZ value and the cash adds).

The gates:

- **debug oracle**: in debug builds, every answer from a record is
  compared with the full fold (as `collateral_view_from` does for the
  scenario records today), so every test and every debug scenario run
  checks it;
- **seeded run hash**: the seeded deployment run (seed
  10500822933213174052, k = 1000, 1200 s) must seal with output hash
  `cb113a333c14da110b2cafd3f486054cd0e3a545d2de236ce225436447ae6e56`
  (1,384,801 inputs) with the records on and off. XM8-26 changed it: the
  `seconds` preset now uses `MarketProfile::LIQUID`. Before XM8-26 (B4
  market) it was
  `80dd744e95f73dfbdd18f46086a7adfc9223b5d3a734a2ec786fb1056856e322`,
  the hash before and after XM8-18;
- the venue golden (`tests/venue.rs` `GOLDEN`), the R-M goldens and the
  full CI, unchanged;
- a property test: random fills, settlements and price publications on
  a few accounts, with the record's view equal to the fold's after every
  step.

## 7. Expected cost

Per order, today: one fold over the account's `P` open positions, with
a memo lookup per term. Late in the seeded run the market makers hold
hundreds of positions, and the fold is about half of the driver's time.

Per order, with the records: O(1) plus the order's own position changes,
which are a handful per fill. Per account per epoch: one fold, on its
first view.

The saving depends on how many orders an account sends per epoch. A
market maker requotes many instruments each second, so it sends tens to
hundreds of orders per epoch; its folds drop by that factor. Agents that
order once per epoch save nothing, but they hold few positions.

Estimate for the last minutes of the seeded run, to be checked by the
measurement:

| | Today (XM8-18) | With records (estimate) |
|---|---|---|
| E1 share of the driver | about 50% | under 10% |
| wall s per simulated s | 0.79 to 0.92 | 0.45 to 0.55 |

The measurement is the same as XM8-18's: the seeded run on the reference
machine with perf, before and after, with the sealed hash. A criterion
bench of one view among many positions with one position changed per
iteration is not part of this change.

Measured on the seeded run (release, with perf, the same machine and
seed, two before and after pairs), from the start of the run to its seal:

| | Before (XM8-18) | With records |
|---|---|---|
| first pair | 1380 s | 744 s |
| second pair | 1448 s | 733 s |

Both builds seal with the hash above. The records answered 1,401,248
views warm, built 71,165 records, recomputed 20,710 positions alone and
left no view to the fold. Of 1,532,096 published mark writes, 160 kept
the previous value, so the finer invalidation of question 2 would save
almost nothing; it stays out.

## 8. Open questions

The review's answers:

1. **Epoch source.** Coarse, no per-instrument versions. The
   implementation counts the mark writes the venue already reports to
   the gate and compares the index by value (section 4.2).
2. **Finer invalidation.** The whole-record rebuild per epoch first; the
   share of republished marks whose value did not change is measured in
   the timing run, and the finer variant is a follow-up only if it pays.
3. **The Collateral step.** It warms the records: it reads every view
   through `pm_view`, so each account's first order in an interval finds
   its record fresh.
4. **Scenario rule.** Out of scope: M2 only. A possible follow-up is to
   read the scenario path's cash, equity and collateral from the same
   records (its `im` and `mm` stay its own), which would share the saving
   with R-M4.
5. **The memo.** Kept; the before and after measurement decides.

## 9. Steps

1. The price epoch, and the record type with its sync from `pm_sync`;
   the debug oracle; no reader yet.
2. `pm_view` reads the record under M2; the property test; the seeded
   run hash and the timing.
3. Optional: the Collateral step warms the records; the finer
   invalidation, if section 8's measurement says it pays.
