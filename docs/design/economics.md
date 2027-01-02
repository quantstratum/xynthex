# Xynthex economics: instruments, reference prices, funding, settlement, ledger

Status: proposed (M1, DES-ECON; pending consensus of COORDINATOR, REVIEWER-2
and REVIEWER). Design only, no code. Amended for X-M3 by XM3-03
(sections 3.1, 3.5 to 3.11, 5.1, 6.3, 9, 14 and 17: full listing, calendar,
rolls and strike refresh).

Base: main `8dac003`. Builds on the vision (`docs/plan/vision.md`, sections
2, 4.5 to 4.7 and the M1 requirements carried from the vision review) and on
ADR 0002 (settlement), 0003 (conventions), 0004 (options on spot) and 0006
(exogenous fundamental). Facts about upstream crates come from the inventory
(`docs/design/inventory/`) and from the source at the commits it pins;
references added here that the inventory does not carry are cited with their
crate version or commit.

Every number marked "default" is a run parameter recorded in the manifest.
Defaults are proposals for M2 and M3, not constants of the design.

## 1. Notation and units

| Symbol | Meaning |
|---|---|
| `t` | simulated time, `SimTime` in ns (DES-CORE, `docs/design/core-sequencer.md` section 3.1). Every instant scheduled here (expiries, TWAP samples, index, mark and premium samples, funding instants) is a whole ms |
| `T` | expiry instant of a dated instrument |
| `tau(t, u)` | year fraction from `t` to `u`, ACT/365 Fixed (ADR 0003), defined once in DES-CORE section 3.1 as `(u - t)` ns `/ 31_536_000_000_000_000`, used as an exact `Decimal` |
| `I_t` | published index value at `t` (section 4) |
| `A_T` | settlement price of expiry `T`: index TWAP (ADR 0002, section 7) |
| `F_A(t, T)` | exchange mark forward of the settlement variable, `E[A_T]` (section 6) |
| `M` | contract size (multiplier): units of underlying per contract |
| `r` | USDC rate, continuously compounded, ACT/365F (section 13) |
| `q` | carry yield of the underlying, continuously compounded (section 13) |
| `D(t, T)` | discount factor `exp(-r * tau(t, T))` |
| `Q` | signed position in lots (long positive), as stored in the ledger |
| `Qc` | signed position in contracts, `Qc = Q * lot`; every valuation and flow uses `Qc`, never `Q` (REVIEWER-2 E1). (`q` alone is the carry yield.) |

All prices (book prices, index, marks, settlement price, strikes, option
premiums) are **per one unit of underlying, in USDC**. The contract size
converts a per-unit price into a per-contract amount; it never enters a
quoted price. A cash amount is always `price * Qc * M` (section 12).

The underlying is a synthetic asset, symbol `XYZ` in this document
(run parameter `underlying.symbol`).

## 2. Number representation and rounding

Determinism (vision 4.1 and 4.2) requires that every value that enters the
ledger or the tape is produced by bit reproducible arithmetic.

### 2.1 Representations

| Quantity | Representation | Default quantum |
|---|---|---|
| Book price | `u128` count of ticks (OrderBook-rs prices are `u128` integer units; inventory OrderBook-rs, "Instrument notion") | 1 tick |
| Book quantity | `u64` count of lots (OrderBook-rs quantities are `u64`) | 1 lot |
| USDC ledger amount | `i128` count of cash quanta | `c_q = 1e-6 USDC`; `c_q` is a power of ten `10^-dp` with `dp <= 28` |
| XYZ ledger amount | `i128` count of base quanta | spot lot (section 3.2) |
| Published values: index, marks, option mark forwards, TWAP fixings, settlement price `A_T`, funding rate | `rust_decimal::Decimal`, rounded to declared decimals at publication | index, marks and forwards: 6 decimals; fixings and `A_T`: the index decimals (6); funding rate: 10 decimals. A run may override the index, mark, forward and funding rate decimals in its manifest; the values in force are part of the manifest hash |
| Positions | `i64` count of lots, signed | 1 lot |

### 2.2 Rounding rules

1. **Trade cash is exact.** Config validation rejects an instrument unless
   `tick * lot * M / c_q` is a positive integer `k_cash`. The cash of a fill
   of `p` ticks and `n` lots is then `p * n * k_cash` quanta, exactly.
2. **Fees truncate toward zero**, per fill, in cash quanta: the same rule as
   `FeeSchedule::calculate_fee` in OrderBook-rs (`src/orderbook/fees.rs`,
   origin/main `54df8eb`: "truncates toward zero"), applied by the ledger to
   USDC notionals (section 10.4).
3. **Published reference values** (index, marks, option mark forwards,
   TWAP fixings, settlement price, funding rate) round half to even to their
   declared decimals once, at publication, from the exact value. A mean
   (a TWAP, `A_T`) is rounded once from the exact sum divided by the count.
   Downstream computations read the published value, never an unrounded
   intermediate. The discount factor `D(t, T)` is not a published value and
   is not rounded (section 2.3).
4. **Per-account flows with a central counterparty** (funding, option
   payoffs, futures settlement) round half to even per account, in cash quanta.
   The CCP account takes the opposite side of every flow, so its balance
   absorbs the rounding residual and the books sum to zero exactly (section 10.1).
   The rule extends to auto-deleveraging closes (section 11.4, ADR 0014):
   each side of a close settles against the CCP, and the gross cash of
   one account on one instrument and one counterparty is one checked
   division of signed 256-bit integers. A counterparty's flow rounds
   half to even. The flow of the liquidated account `L` is the one
   exception: it rounds in its favour, up when it receives and down
   when it pays. The CCP absorbs the residual. Insurance draws are
   differences of ledger integers and need no rounding.
5. **Overflow is an error, never a saturation.** Checked `i128`/`u128`
   arithmetic and checked `Decimal` operations halt the run with a recorded
   error. A halt is itself deterministic.
6. **Margin requirements round up per position** (ADR 0009). Each
   position's `im` and `mm` (section 11.2) are computed from exact values
   and rounded up once to cash quanta; an account's `im` and `mm` are the
   exact sums of the rounded per-position values. A short option's `mm` is
   75 % of its exact `im`, rounded up on its own. This is the rounding of
   margin-rs `linear-im/1` (`TieredLinearIm::linear_v1`). It applies to
   the per-position rule of section 11.2 (the M2 rule and `linear-im/1`);
   a portfolio figure follows rule 7.
7. **A portfolio margin figure rounds up once per account** (ADR 0014).
   A portfolio figure has no per-position parts. Under the scenario rule
   of section 11.2 the sum over positions and the maximum over scenarios
   are exact, and the account's `im` and `mm` are each rounded up once to
   cash quanta. The breakdown is the worst scenario index and each
   position's exact term in it. An option scenario mark is the only
   intermediate that is rounded: half to even, to the mark decimals.

### 2.3 Decimal transcendentals

`exp`, `ln` and `pow` computed by Xynthex (forwards, discount factors, EMA
coefficients) use `rust_decimal`'s software implementations (`maths`
feature): integer arithmetic, identical on every architecture. Constants that
depend only on configuration, such as EMA coefficients, are computed once at
load time and recorded in the manifest.

`f64` is allowed in the core only under DES-CORE rule 5: IEEE basic
operations and `sqrt`, plus transcendentals through the pinned `libm`,
each golden-tested. Two core components use it:

- the option mark kernel (section 6.8);
- the fundamental process (section 4). Xynthex generates it with DES-CORE's
  `libm` GBM/jump kernel (`core-sequencer.md` section 8.4, tier
  `CrossPlatform`).

OptionStratLib's walk uses `f64` `exp` (`d_exp_f64`,
`simulation/traits.rs:627-629` at `ea531437`; REVIEWER item 4). It is a
reference for the process definitions only and never runs in a run that
reaches the tape. OptionStratLib pricing kernels run only in agents and
analytics (section 8).

## 3. Instrument definitions

### 3.1 Common fields

Every instrument has an immutable spec. The specs of the initial listing
are recorded in the manifest. The spec of an instrument listed later (a
roll or a strike refresh, sections 3.8 and 3.9) is recorded in its listing
output on the tape:

- `instrument_id` (`u32`, dense, assigned in listing order, never reused)
  and `symbol`.
  The initial listing order is spot, futures by expiry, perp, then options
  by (expiry, strike, call before put). Later listings take the next ids,
  in the order of section 3.8. Every
  per-instrument loop runs in `instrument_id` order, except marks, which
  run by kind first (section 14);
- `kind`: `Spot`, `Future`, `Perpetual`, `Option`;
- `underlying` (`XYZ`), quote and settlement currency (`USDC`, ADR 0003);
- `contract_size M`, `tick`, `lot`, `min_qty`, `max_qty` (in lots);
- `fee_schedule` id (section 10.4);
- for dated instruments: `expiry T`, its calendar date (section 3.7), the
  settlement window (section 7) and `listing_time`.

The matching engine keeps none of this; the books see only ticks, lots and
the order flow (inventory OrderBook-rs: "No instrument semantics in this
crate"). Upstream issue U9 proposes optional spec metadata in OrderBook-rs
snapshots for observability only.

Symbols: spot `XYZ-USDC`; future `XYZ-YYYYMMDD`; perpetual `XYZ-PERP`;
option `XYZ-YYYYMMDD-STRIKE-C|P`. The option grammar is Option-Chain-OrderBook's
(inventory: "exactly `UNDERLYING-YYYYMMDD-STRIKE-C|P`"; strike is a `u64`).
`YYYYMMDD` is the calendar date of the expiry (section 3.7). On the real
calendar it is the UTC date of `T`. The grid holds at most one expiry per
calendar date, so symbols are unique on every calendar.

### 3.2 Spot

- One book `XYZ-USDC`. `M = 1` by definition: a lot is an amount of XYZ.
- A fill moves XYZ and USDC between the two accounts in the same sequencer
  step (delivery versus payment). There is no counterparty risk and no CCP leg.
- Defaults: `tick = 0.01` USDC, `lot = 0.001` XYZ (`k_cash = 10`).
- v1 has no borrowing. A spot sell needs available XYZ and a buy needs
  available USDC (section 11.2). Short spot exposure goes through the perp or
  futures. Spot borrow is a later extension, with margin-rs.

### 3.3 Dated futures

- Linear, USDC margined, cash settled at `A_T` (ADR 0002, 0003).
- Defaults: `M = 0.01` XYZ, `tick = 0.01`, `lot = 1` contract (`k_cash = 100`).
- No premium changes hands at a fill. Fills change positions and cost basis;
  cash moves only on realisation, fees and final settlement (section 9).
- Trading is open until `T`. The settlement window `(T - W, T]` is a trading
  period like any other.

### 3.4 Perpetual swap

- Linear, USDC margined, no expiry, funding every `H` (section 15; default
  `H` = 8 h, ADR 0003).
- Defaults: same as futures (`M = 0.01`, `tick = 0.01`, `lot = 1`).

### 3.5 Options

- European, written on the index (ADR 0004), cash settled on `A_T` with
  automatic exercise strictly in the money (ADR 0002).
- Premium is quoted per unit of XYZ in USDC and paid in full at the fill:
  the buyer pays `p * n * k_cash`, the seller receives it.
- Defaults: `M = 0.1` XYZ, `tick = 0.01`, `lot = 1` contract (`k_cash = 1000`).
  v1 uses a single tick per instrument; a price-dependent tick schedule is a
  later extension.
- Strikes are integer USDC (Option-Chain-OrderBook's strike is a `u64` in the
  symbol and the strike map; inventory: "Fractional strikes: absent"). The
  default reference level `S_0` (run parameter, default `1000` USDC) keeps
  integer strikes dense enough. Grid per expiry: `strikes.count` strikes
  (default 40) around the rule 3 forward `F_model(t, T)` at listing.
  Spacing is 1 % of `S_0` for expiries up to 7 calendar days at listing,
  2.5 % up to 35 days and 5 % beyond, each rounded to an integer USDC.
  The spacing and the lattice of a chain are fixed at its listing. Each
  roll lists a chain with a new grid, and strike refresh only adds strikes
  to a listed chain. Section 3.9 defines the generator and the refresh in
  integer arithmetic. They are Xynthex code. Option-Chain-OrderBook's
  `StrikeGenerator` stays banned in the core (DES-CORE section 10.2), and
  strikes enter the leaf hierarchy only through `get_or_create_strike`.
  In M2, and with `lifecycle.listing = declared` (section 3.6), the
  strikes are the declared ones and there is no refresh.

### 3.6 Expiry grid

- **Listing mode** (`lifecycle.listing`, run parameter). `declared`
  (default) lists at `t_0` the instrument set the manifest declares and
  never rolls: this is M2 (one option chain and one dated future on the
  same expiry, decision P1, section 17), and the R-M2 goldens keep it.
  `grid` lists the full grid below at `t_0` and rolls it (section 3.8).
  The rest of this section, and sections 3.7 to 3.9, apply to `grid`.
- **Expiry instants.** Every expiry is a calendar date at
  `expiry_time_of_day` (default 08:00 UTC on the simulated clock; ADR
  0002). Dates and their instants come from the run calendar of section
  3.7: `n` is a calendar day number and `T(n)` its expiry instant, stored
  as an absolute ms timestamp. On the real calendar `T(n)` is 08:00 UTC of
  that date.
- **Rules.** Four rules, in this fixed order, each an ascending sequence
  of calendar dates:
  - `D` (daily): every date;
  - `W` (weekly): every Friday;
  - `M` (monthly): the last Friday of every month;
  - `Q` (quarterly): the last Friday of March, June, September and
    December.

  A date can match several rules: every `Q` date is also an `M`, a `W` and
  a `D` date. The **class** of a date is the last rule in the order
  `D, W, M, Q` that it matches.
- **Grid at a cut-off.** For a cut-off instant `u`, the dates in play are
  those with `T(n) > u`, strictly. `E_opt(u)` is built by taking the rules
  in the order `D, W, M, Q`: each rule takes its next two dates in play
  that no earlier rule has taken. The rule that takes a date **owns** it.
  `E_opt(u)` therefore always holds 8 distinct expiries, two owned by each
  rule. A date that matches more than one rule is counted once and belongs
  to the first rule in the order that reaches it; the later rule extends
  to its own next date.
- **Futures.** `E_fut(u)` is built the same way from the futures rules, in
  the order `W, M, Q`, on the same dates in play: `W` takes its next two
  dates, `M` its next one date not already taken, `Q` its next two dates
  not already taken. `E_fut(u)` always holds 5 distinct expiries (D8;
  vision 2 and DES-CORE section 14, B4: 7 linear books with spot and the
  perp). Ownership among futures is separate from ownership among option
  expiries: a future never changes its expiry. The run parameter
  `lifecycle.futures_second_weekly` (default `true`) set to `false` lets
  `W` take one date, which gives 4 futures.
- **Initial grid.** At `t_0` the cut-off is `u = t_0 + min_listing_lead`
  (default 1 h), so a run that starts at 07:59 does not list an expiry one
  minute away. The listed expiries are `E_opt(u)` and `E_fut(u)`.
  Exception (ADR 0025): a `serve` run of the `seconds` and `short`
  presets, which continues the run before it, lists with no lead
  (`u = t_0`), so a date listed by one run is listed by the next until it
  settles. An expiry whose window `(T - W, T]` opened before `t_0` keeps
  it (ADR 0025 addendum): the run carries the samples the runs before it
  fixed (their count and exact sum, in its manifest), lists it with
  `listing_time = T - W` and settles at the TWAP of every sample of the
  window. Without a carry that accounts for them (a run that does not
  continue) it is listed with the window `(t_0, T]` and settles at the
  TWAP of the fixings taken in the run.
- **Constraint `E_fut ⊆ E_opt`** (ADR 0004). It holds for every cut-off by
  construction and is still checked when the config is validated and after
  every roll; a violation halts the run. A future and the options of the
  same expiry share one settlement window and one `A_T` (section 7).
- **Time to expiry** is always `tau(t, T)` from Xynthex's own expiry table.
  Option-Chain-OrderBook's symbol expiry is 23:59:59 UTC (inventory: "Expiry
  instant consistency"), and its `calculate_tte_years` reads `Utc::now()`.
  Neither is used for economics (upstream issues U7, U8).
- **Rolls.** At every settlement the grid moves to the cut-off `u = T`, so
  the counts stay constant (section 3.8).

Worked example, real calendar, `t_0 = 2027-01-01T00:00:00Z` (a Friday),
cut-off 01:00:

| Rule | Option expiries owned | Futures expiries owned |
|---|---|---|
| `D` | 2027-01-01, 2027-01-02 | |
| `W` | 2027-01-08, 2027-01-15 | 2027-01-01, 2027-01-08 |
| `M` | 2027-01-29, 2027-02-26 | 2027-01-29 |
| `Q` | 2027-03-26, 2027-06-25 | 2027-03-26, 2027-06-25 |

2027-01-01 is a Friday, so it matches `D` and `W`. Among option expiries
`D` owns it and `W` extends to 2027-01-15. Among futures `W` owns it.

Worked example, a start just before an expiry:
`t_0 = 2027-01-01T07:59:00Z`. The cut-off is 08:59, and `T` of 2027-01-01
(08:00) is not later, so that date is not listed and nothing settles at
08:00 that day. The option expiries are 2027-01-02 and 2027-01-03 (`D`),
2027-01-08 and 2027-01-15 (`W`), 2027-01-29 and 2027-02-26 (`M`),
2027-03-26 and 2027-06-25 (`Q`). The futures are 2027-01-08, 2027-01-15,
2027-01-29, 2027-03-26 and 2027-06-25. The first settlement is
2027-01-02T08:00:00Z. A cut-off equal to an expiry instant excludes it:
with `t_0 = 2027-01-01T07:00:00Z` the result is the same.

Worked example, one date shared by three futures rules:
`t_0 = 2027-03-25T09:00:00Z`. 2027-03-26 is the next Friday, the last
Friday of March and a quarterly date. The futures are 2027-03-26 and
2027-04-02 (`W`), 2027-04-30 (`M`, since 2027-03-26 is taken), 2027-06-25
and 2027-09-24 (`Q`, for the same reason): 5 futures. Taking each rule's
own first dates without this rule (`W` 2027-03-26 and 2027-04-02, `M`
2027-03-26, `Q` 2027-03-26 and 2027-06-25) would give only 3 distinct
futures.

### 3.7 Calendar

The calendar maps simulated instants to calendar dates. It is declared per
run and recorded in the manifest (D7).

| Parameter | Default | Meaning |
|---|---|---|
| `calendar.day` | 86 400 s | length of one calendar day on the simulated clock |
| `calendar.anchor_instant` (`a`) | `1970-01-01T00:00:00Z` (`SimTime` 0) | the instant at which the anchor date starts |
| `calendar.anchor_date` | 1970-01-01 | the calendar date that starts at `a`; `n_a` is its day number |
| `expiry_time_of_day` | 08:00 (28 800 s) | offset of the expiry instant from the start of its calendar day |
| `min_listing_lead` | 1 h | cut-off lead of the initial grid (section 3.6) |

Definitions, all in integer ns:

- Day numbers count days from 1970-01-01 in the proleptic Gregorian
  calendar (day 0 is a Thursday), as `SimTime::utc_date` does.
- The day number of an instant `t >= a` is
  `n(t) = n_a + floor((t - a) / calendar.day)`.
- The expiry instant of day `n` is
  `T(n) = a + (n - n_a) * calendar.day + expiry_time_of_day`.
- The calendar date of an expiry `T(n)` is the civil date of day `n`. It
  is the `YYYYMMDD` of the symbol (section 3.1).

**Real calendar.** The defaults: `calendar.day = 86 400 s` with the anchor
at `SimTime` 0. Then `n(t)` is the UTC day number of `t`, every date is a
UTC date and `T(n)` is `expiry_time_of_day` UTC on that date. R-FULL and
every run that makes a claim about calendar time use it.

**Compressed calendar.** Any other `calendar.day`. A calendar day is then
shorter than 24 h of simulated time, and the anchor says which calendar
date the run starts in. The weekday, month and quarter rules of section
3.6 apply to the calendar date, unchanged. The compressed calendar
changes one thing, the length of a day, and so the time between expiries.
It changes nothing else: `tau` is still elapsed simulated time (section
1), and the index, mark, TWAP, premium and funding intervals keep their
own parameters.

One day length, and not one period per rule, is the declared parameter.
Four independent periods could not reproduce the real calendar, where a
month holds four or five Fridays and a quarter thirteen or fourteen. With
one day length the sequence of rolls, written in calendar dates, is the
same on both calendars by construction: two runs whose starts have the
same calendar date and lie on the same side of that day's cut-off
`T(n) - min_listing_lead` list and roll the same dates under the same
rules (required test, section 3.8).

Validation (`lifecycle.listing = grid`), each a typed rejection:

- `calendar.day`, `calendar.anchor_instant`, `expiry_time_of_day` and
  `min_listing_lead` are whole ms, and `calendar.day > 0`;
- `expiry_time_of_day < calendar.day`;
- `calendar.day = 86 400 s` requires the default anchor, so a calendar
  with real days is the UTC calendar;
- `t_0 >= calendar.anchor_instant`;
- the settlement window fits every listing: `W <= min_listing_lead` (the
  initial grid) and `W <= 2 * calendar.day` (a roll lists a `D` date two
  days ahead, the shortest life of a rolled instrument);
- every `T(n)` meets the alignment section 7 requires of an expiry;
- `strikes.count` is even and at least 2;
- `strikes.spacing_days` is strictly ascending, and `strikes.spacing_bps`
  has exactly one more entry than it (three spacings for two bounds),
  each positive;
- `strikes.refresh_interval` is `off`, or a positive whole number of ms
  that divides `calendar.day`;
- every listed date has a year from 1970 to 9999. A later roll that would
  break this halts the run (section 2.2 rule 5).

**The R-M3 calendar.** The gate scenario R-M3 runs on a compressed
calendar (D7). Proposed values, declared in its manifest and open to
XM3-20, which owns the scenario:

| Parameter | R-M3 value | Reason |
|---|---|---|
| `calendar.day` | 120 s | 42 calendar days fit in 84 simulated minutes |
| `calendar.anchor_date` | 2027-12-30 | the quarterly date 2027-12-31 settles on the second day |
| `calendar.anchor_instant` | `t_0` | the run starts at the start of the anchor date |
| `expiry_time_of_day` | 40 s | one third of the day, as 08:00 is of 24 h |
| `min_listing_lead` | 30 s | at least the settlement window |
| settlement window `W`, interval `delta` | 30 s, 1 s | `N = 30` fixings |
| duration | 42 calendar days (5 040 s) | the shortest span from that anchor in which a date of every class settles and every rule lists a date: 42 settlements, from 2027-12-30 to 2028-02-09 |

In that span the classes of the settled dates are `Q` (2027-12-31), `M`
(2028-01-28), `W` (four dates) and `D`, and the rules that list a new
option expiry are `Q` (2028-09-29, listed on 2028-01-12), `M` (2028-04-28,
listed on 2028-02-09), `W` and `D`. The funding interval is not scaled by
the calendar: R-M3 declares an `H` that puts a funding instant inside the
run.

**Option-Chain-OrderBook expiration key.** The leaf hierarchy needs an
`ExpirationDate` per expiry (DES-CORE section 8.1). Its key is the nominal
instant `n * 86 400 s + (T(n) - start of day n)`: the calendar date at the
expiry's offset in UTC. On the real calendar this is `T(n)` itself, as in
M2. On a compressed calendar it keeps one key and one symbol date per
expiry. It is never used for economics.

### 3.8 Rolls

A roll happens at every settlement of a listed expiry and nowhere else.
At the settlement instant `T`, sub-step 2.6 settles the instruments of
expiry `T` (section 9, steps 1 to 5), and sub-step 2.7 at the same `T`
lists the replacements (step 6).

**Option expiries.** After the roll the listed, unexpired option expiries
are exactly `E_opt(T)`: the grid of section 3.6 at the cut-off `u = T`,
with no lead. Three facts follow from the construction; each is a
required test:

1. The expiry that settles is always the first `D` date, whatever its
   class: every date becomes one of the next two dailies before it
   expires.
2. `E_opt(T)` contains every expiry listed before `T` except `T` itself,
   plus exactly one new date. No listed expiry is ever dropped.
3. The new date is found by this cascade, which is the stateful form of
   the same definition. `D` takes its next date `x`. If `x` is not listed,
   `x` is the new expiry and `D` is the rule that lists it. If `x` is
   listed, its owner `k` hands it to `D` and takes its own next date not
   yet listed, and the test repeats with rule `k`, then with the rule that
   owned that date, up to `Q`.

So the rule a shared date belongs to is not fixed for its life: at every
instant it belongs to the first rule, in the order `D, W, M, Q`, that
reaches it, and it moves towards `D` as it approaches. "The next date of
the same rule" is the date the cascade ends on.

**Futures.** After the roll the listed, unexpired futures are exactly
`E_fut(T)`. A future settles only on a Friday, and it is always the first
`W` date of the futures rules. If no future has expiry `T`, no future is
listed. Otherwise exactly one new future is listed, found by the same
cascade over the futures rules `W, M, Q`.

**Roll record.** Each roll is recorded in the listing output:
`(T, class of T, option cascade, new option date, rule that lists it)`
and, when a future settled, `(futures cascade, new futures date, rule
that lists it)`. A cascade is the list of rules whose dates changed, in
order. The **rule sequence** of a run is the sequence of its roll
records, with dates written as calendar dates. The exit gate reads it
with these two definitions:

- a rule **settles** when a date of that class settles;
- a rule **rolls** when a roll record names it as the rule that lists the
  new option expiry.

**Order inside sub-step 2.7 and ids.** One lifecycle input at `T` lists,
in this order, each instrument taking the next `instrument_id`:

1. the new future, if any;
2. the options of the new expiry, by strike ascending, call before put,
   on the grid of section 3.9;
3. the strikes added by a refresh due at `T`, by expiry ascending, then
   strike ascending, call before put (section 3.9).

Each listed instrument gets its seed mark (section 5.1) in the same order
and is `Active` from the end of 2.7. After a roll, `instrument_id` order
is no longer the order (kind, expiry, strike). Nothing depends on that:
marks run by kind and then by `instrument_id` (section 14), and the mark
forward of every option expiry is computed once per mark event, in
ascending expiry order, after the futures and perp marks and before any
option mark.

**Invariants** after every lifecycle input (required tests):

- 8 unexpired option expiries and 5 unexpired futures (4 with
  `lifecycle.futures_second_weekly = false`);
- `E_fut ⊆ E_opt`;
- the listed sets and the owners equal the stateless `E_opt(T)` and
  `E_fut(T)`;
- for two runs on the same calendar that start at `s_1 < s_2`, the
  unexpired expiries are equal at every instant from
  `s_2 + min_listing_lead` on: a run that starts late lists what an
  earlier run has rolled into.

Worked examples, real calendar, every instant 08:00 UTC.

*A. A date shared by rules at roll time.* Wednesday 2027-01-13 settles.

| Rule | Owned before | Owned after |
|---|---|---|
| `D` | 2027-01-13, 2027-01-14 | 2027-01-14, 2027-01-15 |
| `W` | 2027-01-15, 2027-01-22 | 2027-01-22, 2027-01-29 |
| `M` | 2027-01-29, 2027-02-26 | 2027-02-26, 2027-03-26 |
| `Q` | 2027-03-26, 2027-06-25 | 2027-06-25, 2027-09-24 |

`D` takes Friday 2027-01-15 from `W`. `W` takes 2027-01-29, the last
Friday of January, from `M`. `M` takes 2027-03-26, a quarterly date, from
`Q`. `Q` lists 2027-09-24. The record is
`(2027-01-13, D, [D, W, M, Q], 2027-09-24, Q)`. One chain is listed, and
no future, since no future expires on a Wednesday.

*B. The quarterly roll.* Friday 2027-03-26, of class `Q`, settles: its
option chain and its future. `D` owns it by then, with 2027-03-27. `D`
takes 2027-03-28, which is not listed: the new chain is 2027-03-28,
record `(2027-03-26, Q, [D], 2027-03-28, D)`. The futures before are
2027-03-26 and 2027-04-02 (`W`), 2027-04-30 (`M`), 2027-06-25 and
2027-09-24 (`Q`); `W` takes 2027-04-09, not listed: the new future is
2027-04-09, listed by `W`. The quarterly replacements were listed
earlier: the chain 2027-09-24 on 2027-01-13 (example A) and the future
2027-09-24 on Friday 2027-02-12, when the futures `W` took 2027-02-26
from `M`, `M` took 2027-03-26 from `Q`, and `Q` extended. The next
quarterly chain, 2027-12-31, is listed on Wednesday 2027-04-14 and its
future on Friday 2027-05-14.

*C. A monthly future.* Friday 2027-01-15 settles. Futures before:
2027-01-15 and 2027-01-22 (`W`), 2027-01-29 (`M`), 2027-03-26 and
2027-06-25 (`Q`). `W` takes 2027-01-29 from `M`; `M` takes 2027-02-26,
not listed. The new future is 2027-02-26, listed by `M`. Its option chain
has been listed since `t_0`, so `E_fut ⊆ E_opt` holds.

*D. A start just before an expiry.* Section 3.6: with
`t_0 = 2027-01-01T07:59:00Z` nothing settles at 2027-01-01T08:00:00Z.
That instant is still a refresh instant (section 3.9), so with the
default `strikes.refresh_interval` the first lifecycle input after `t_0`
is a 2.7 input alone at 08:00, one minute after the listing. It lists a
strike only if `F_model` has left a chain's window in that minute; the
chains 2027-01-02 onwards all have `T > t + min_listing_lead` and are
examined. The first settlement is 2027-01-02T08:00:00Z, and its 2.7
lists the chain 2027-01-04 by `D`. From
2027-01-01T08:59:00Z on, the run has the same unexpired expiries as the
run that started at 00:00.

**Required tests.**

XM3-06 (full listing at `t_0`):

- the three fixtures of section 3.6, with dates, owners and futures;
- a property test over start instants (every hour of at least 400
  calendar days, plus `T(n) - min_listing_lead` and the ms on either
  side): 8 distinct option expiries, 5 futures, `E_fut ⊆ E_opt`;
- ids in the section 3.1 order, a seed mark per instrument, and each book
  tradable from `t_0 + 1 ns`;
- every rejection of section 3.7, one test each;
- on a compressed calendar, symbols are unique and equal the calendar
  date;
- `lifecycle.listing = declared` leaves the R-M2 goldens unchanged.

XM3-07 (rolls):

- examples A, B and C as fixtures, on the roll records;
- a property test over start instants, stepping the lifecycle alone over
  at least 400 calendar days: the invariants above after every input,
  exactly one new option expiry per settlement, and one new future
  exactly when a future settled;
- calendar equivalence (exit gate item 1): the lifecycle alone, stepped
  over at least 92 calendar days from starts at 00:00, at
  `T(n) - min_listing_lead` and 1 ms either side of it, on each of the
  seven weekdays, gives the same rule sequence on the real calendar and
  on the R-M3 calendar;
- ids after a roll follow the order of this section, and sub-step 2.3
  still runs by kind;
- settlement runs before the listing at the same `T`, and replay equals
  live across a roll;
- the strike refresh, release and counting tests of sections 3.9 to
  3.11.

XM3-08 (reference prices on the full set): section 6.3.

### 3.9 Strike grid and refresh

The generator is integer arithmetic on declared parameters (D9).

| Parameter | Default | Meaning |
|---|---|---|
| `strikes.count` (`n_K`) | 40 | strikes per expiry at listing; even, at least 2 |
| `strikes.spacing_bps` | 100, 250, 500 | spacing as a share of `S_0`, per bucket |
| `strikes.spacing_days` | 7, 35 | upper bounds, in calendar days to expiry at listing, of the first two buckets |
| `strikes.refresh_interval` | `calendar.day` | time between refresh instants; `off` disables refresh |

The spacings, bounds and count are the values section 3.5 gave before
X-M3; they are now declared parameters. The default refresh interval is one calendar
day, so every refresh instant is an expiry instant `T(n)`. From the first
settlement of a run on, each `T(n)` has a settlement, and refresh runs in
the 2.7 input of the daily roll and adds no lifecycle instant. Before
that, a run whose initial grid skips an expiry inside `min_listing_lead`
has one refresh-only 2.7 input at the skipped instant (section 3.8,
example D).

**Spacing.** For a chain of expiry `T` listed at `t`, the days to expiry
are `n(T) - n(t)`, an integer. The bucket is the first whose bound is not
exceeded, or the last. The spacing is `d = nice(S_0 * bps / 10 000)`, an
integer in USDC, where `nice(x)` is the round step nearest `x` in ratio:
the steps are 1, 2 and 5, then `{1, 2, 2.5, 5} * 10^k` for `k >= 1` (10,
20, 25, 50, 100, 200, 250, 500, ...); `x <= 1` gives 1; between two
consecutive steps `a < b`, `x` takes `b` when `x^2 > a * b` and `a`
otherwise (a tie goes down; none occurs, since no pair has a whole
geometric mean). Exact decimal arithmetic. With `S_0 = 1000`: 10 up to 7
days, 25 up to 35 days, 50 beyond; with `S_0 = 1100` (a continued run's
carried index) the same, where `round_half_even` gave 11, 28 and 55; with
`S_0 = 1500`: 20, 50 and 100. The relative width of a chain is kept
within a factor of `sqrt(2)` as `S_0` moves. `d` is fixed for the life of
the chain, and every strike of the chain is a multiple of `d`.

**Grid at listing.** The centre `c` is `F_model(t, T)` (section 6.4) as
published at the forward decimals. It reads the index and the declared
carry and no book.

- `k_lo = d * floor(c / d)`: the largest multiple of `d` not above `c`.
- `lo = max(d, k_lo - (n_K / 2 - 1) * d)` and `hi = lo + (n_K - 1) * d`.
- The strikes are `lo, lo + d, ..., hi`: `n_K` strikes, half of them at
  or below `c` and half above, unless the floor at `d` shifted the
  window up.

A value of `c` on the lattice counts as at or below: with `c = 1000` and
`d = 10` the strikes are 810 to 1200, twenty up to 1000 and twenty from
1010. With `c = 999.999999` they are 800 to 1190. With `d = 50` and
`c = 870`, `k_lo = 850` and the unshifted window would start at -100, so
`lo = 50` and the strikes are 50 to 2000. An overflow of `u64` halts the
run (section 2.2 rule 5).

**Refresh.** Refresh instants are
`calendar.anchor_instant + expiry_time_of_day + k * strikes.refresh_interval`,
for integers `k`, strictly after `t_0`. The interval is whole ms and
divides `calendar.day`, so every expiry instant is a refresh instant. At
a refresh instant `t`, sub-step 2.7, after the roll listings of `t`, takes
each chain in ascending expiry `T` that is `Active`, was listed before
`t`, and has `T > t + min_listing_lead`:

- `c = F_model(t, T)`, and `lo'`, `hi'` the window of the rule above for
  this `c` and the chain's own `d`;
- with `lo`, `hi` the chain's current lowest and highest strike, every
  multiple of `d` in `[min(lo, lo'), lo)` and in `(hi, max(hi, hi')]` is
  listed, call and put.

Refresh only adds. A strike is never removed, halted or moved before its
expiry, so resting orders and positions are untouched. The chain stays
one contiguous run of multiples of `d`, also after an index jump wider
than the window. Each added series is an ordinary listing: next ids in
the order of section 3.8, the seed mark of section 5.1, `Active` from the
end of 2.7. A chain inside `min_listing_lead` of its expiry gets no new
strike. Nothing bounds the number of series but the path of the index.

Worked example, `S_0 = 1000`. The chain 2027-01-29 is listed at
`t_0 = 2027-01-01T00:00:00Z`, 28 calendar days ahead, so `d = 25`. With
`c = 1003.10`, `k_lo = 1000`, `lo = 1000 - 19 * 25 = 525` and
`hi = 525 + 39 * 25 = 1500`. At the refresh of 2027-01-10T08:00:00Z the
index has risen and `c = 1088.40`: `k_lo = 1075`, `lo' = 600`,
`hi' = 1575`. The strikes 1525, 1550 and 1575 are listed, six series, in
the order 1525-C, 1525-P, 1550-C, 1550-P, 1575-C, 1575-P. The strikes 525
to 575 stay. At the next refresh `c = 1012.00` gives the window 525 to
1500, inside 525 to 1575, and nothing is listed.

Required tests (XM3-06 for the grid, XM3-07 for the refresh): the
examples above as fixtures, the lattice tie and the floor at `d` among
them; a property test over `(c, d, n_K)` that the listing grid has `n_K`
positive multiples of `d`; refresh never removes a strike, keeps the
chain contiguous, skips a chain listed in the same input and a chain
inside the lead, and assigns ids in the stated order; replay equals live
across a refresh. Every run reports the number of series refresh added,
in total and per chain, and the R-M3 golden asserts a declared upper
bound on the total.

### 3.10 Release of expired instruments

An instrument that reaches `Expired` (section 9, step 5) holds no resting
order and no open position. Its state is released in the same input, at
the end of sub-step 2.6, in `instrument_id` order:

- **Book.** The router slot keeps the id, the spec and the status
  `Expired`; its book is dropped. For options the leaf handles of the
  expiry are dropped and its expiration is removed from the leaf
  hierarchy, through `remove` on the Option-Chain-OrderBook expiration
  manager (0.15). There is no runtime branch here. XM3-07 settles it
  once, as a checked item: either a test shows that this `remove` path
  reads no clock, under the `lint-selftest` setup of DES-CORE section
  10.2, or the code never calls it, the empty node stays for the run,
  and this paragraph is amended to say so. Slots are never removed and
  ids are never reused, so the router stays dense.
- **Order table and reservations.** The mass cancel of step 1 has already
  removed every order of the instrument and released its reservations.
  Release checks that none is left; one left is a `Fatal` output.
- **Positions.** Each `(account, instrument)` position has `Q = 0` and
  `basis = 0`. It leaves the set that collateral views (2.8), margin and
  marks iterate, and its `realised`, `fees` and `funding` counters move
  to a closed-position record kept to the end of the run. Views are
  unchanged by this, since a zero position adds nothing to them.
- **Reference state.** The mark, the basis EMA and the fixing window of
  the instrument are dropped after the settlement record is written. No
  mark is published for an `Expired` instrument.

Release runs under `lifecycle.listing = grid` only. Under `declared`
(M2) nothing is released: a settled future keeps publishing its `Settled`
mark until the end of the run, as in X-M2, so the R-M2 goldens keep their
hashes.

The removal of an expiration from the leaf hierarchy uses
`ExpirationOrderBookManager::remove` of Option-Chain-OrderBook 0.15,
which keys its map by the structural `ExpirationKey`
(`orderbook/expiration_key.rs`) and never reads a clock; with chrono
built without its `clock` feature (DES-CORE section 10.2) no clock is
reachable. This is the checked item of XM3-07; no runtime fallback
exists.

Release emits no output and changes no balance, so it is not visible on
the tape. An order or a cancel that arrives later for the instrument is
rejected from the slot status, as before. Required tests (XM3-07): after
every settlement the number of live books equals the number of
instruments that are not `Expired`; an order for an expired id is
rejected with the expired reason; the closed-position counters equal the
journal; a run of at least 400 calendar days of lifecycle keeps the live
book count constant apart from refresh.

### 3.11 Quote presence window `W_list`

The quote presence criteria (plan `x-m3.md` section 6.1) count, per market
maker and per instrument, the collateral views (2.8) at which the
instrument is `Active`. `W_list` (run parameter, a duration,
`W_list >= 0`) delays the first counted view of every instrument:

- an instrument listed at `t_list` is counted at the views with
  `t >= max(t_warm, t_list + W_list)`, where `t_warm` is the end of the
  scenario's warm-up;
- the run of consecutive views with a side missing, which `G_quote`
  bounds, starts at zero at the first counted view;
- counting stops at the last view before the instrument leaves `Active`.

It applies to every listing: the initial one, rolls and refresh strikes.
Default `W_list = 2 s`: two default mark intervals. The first quote on a
new instrument is a reaction to its listing delivery (DES-CORE section
2.2 rule 8), and the options market maker of B4 requotes at least every
1 s, so one interval covers the delivery and the quote and the second is
slack. A run with slower declared latencies declares a larger value.
`W_list` is recorded in the manifest with `G_quote` and `r_quote`.
Required test (XM3-07, in the gate harness): a view before
`t_list + W_list` is not counted, the view at exactly `t_list + W_list`
is, and `W_list = 0` counts the view of the listing instant.

## 4. Index

The index `I_t` is a step function. It changes only at index update events,
which run every `index_interval` (default 1 s) as the first step of
sampling at `t` (section 14). Sampling at `t` runs after the fundamental
update at `t` and before any order arrival at `t`. It therefore sees the
fundamental at `t`, and books as left by every event with time `< t`
(section 14). Every consumer (marks, TWAP, premium samples, margin,
frontend) reads the published series, never a book or the fundamental
directly. Every update is recorded in the tape.

Source, declared per run (`index.source`; vision 4.6):

1. `fundamental`: `I_t = S_t`, the fundamental price process (ADR 0006)
   at the sample instant, including an update at `t` itself (DES-CORE class
   1 runs before sampling; section 14).
   The index cannot be manipulated through the books. The process is
   generated in Xynthex under DES-CORE's deterministic arithmetic (section
   2.3), so `S_t` is bit reproducible.
2. `spot_book`: built from the spot book as left by the arrivals with time
   `< t`.
   - If both sides are present and the spread is at most `index.max_spread_bps`
     (default 50 bps of the previous index), `I_t` is the mid.
   - Otherwise `I_t = I_{t-}` (stale), and the update records a staleness
     counter.
   - Optional `index.max_move_bps` (default off) clamps each update against
     the previous value.
   - This source is manipulable by design: a research feature that must be an
     explicit choice (vision 4.6).

Initial value: `I_{t_0} = S_0` for both sources.

## 5. Mark prices

Marks run every `mark_interval` (default 1 s; options may use a separate
`option_mark_interval`, default 1 s), in the sampling step: they read
books as left by arrivals with time `< t`, and the index and fixings
already published at `t` (section 14). A mark event records, for each
instrument, the mark value and the method branch it took (for example which
forward rule an option used). Book-derived terms use a validity test.

`option_mark_interval` is a positive multiple of `mark_interval` and a run
parameter of the initial config (config schema 4, DES-CORE 10.2). Option
marks, and the forwards of section 6.3 that they use, are published at the
mark events whose instant is a multiple of `option_mark_interval` on the
simulated clock; at the other mark events only spot, futures and perp
marks are published, and the last option marks stand for collateral.

- The instants are counted on the absolute simulated clock, not from
  `t_0`. A run validates that `t_0` is a multiple of
  `option_mark_interval`, so its first option mark event is at `t_0` plus a
  whole number of intervals.
- Settlement. An expiry instant `T` that is not a multiple of
  `option_mark_interval` gets no option mark at `T`: the options of `T`
  keep their last mark, published before `T`, in the collateral views of
  `T` until they settle in sub-step 2.6. Settlement reads `A_T`, never a
  mark, so this changes no cash flow; it only delays the last mark. With
  the default (equal to `mark_interval`) every mark event is an option
  mark event.

- **Valid book.** Both sides are present, and the spread is at most
  `mark.max_spread_bps` (default 100 bps of `I_t`).
- **Impact prices.** `IBP` and `IAP` are the volume-weighted prices of a
  market sell and a market buy of `impact_qty` lots (default 10 lots).
  They are computed exactly from the integer fills that
  `OrderBook::simulate_market_order` returns (OrderBook-rs `book.rs:3503`,
  origin/main `54df8eb`). `MarketImpact::avg_price` is `f64` and is not used.
  A side without enough depth has no impact price.
- **Impact mid.** `(IBP + IAP) / 2` when both exist.

The defaults of this section are not what the simulator's presets run
with: `docs/deploy.md`, "The run", gives theirs.

Smoothing uses an exponential moving average over valid samples, with a
half-life `h`:

`B_k = B_{k-1} + alpha * (x_k - B_{k-1})`, with `alpha = 1 - 2^(-mark_interval / h)`.

`alpha` is computed once at load time (section 2.3). An invalid sample leaves
`B` unchanged.

| Instrument | Mark |
|---|---|
| Spot | `I_t` |
| Future `T` | `mark_F = F_model(t, T) + (m/N) * B_F`. `B_F` is the EMA of the open-part basis `x = (N/m) * (impact_mid - F_model(t, T))`, sampled only while `m > 0`. `B_F` is clamped to `±fut.max_basis * I_t` (default 5 %), with `h` default 5 min, and starts at 0. `F_model` is the rule 3 forward of section 6.4 and includes the fixed TWAP samples. The basis scales with the open fraction `m/N`, so `mark_F` converges to `A_T` exactly: at the last fixing `m = 0` and `mark_F = A_T` (REVIEWER item 2). |
| Perpetual | `mark_P = I_t + B_P`, with `x = impact_mid - I_t`, `B_P` clamped to `±perp.max_basis * I_t` (default 3 %), `h` default 5 min, `B_P` starts at 0. |
| Option `(K, T)` | model mark, section 6.5 |

With no valid samples, a future marks at its model forward and the perp at
the index. This fallback is deterministic and recorded.

### 5.1 Seed mark at listing

An instrument listed at `t` (DES-CORE sub-step 2.7) runs after the regular
marks of `t` (2.3). So that its book is tradable from `t + 1 ns`, listing
publishes a deterministic seed mark at `t`, with the same rules as the
regular marks (REVIEWER-2 E5; coordinator decision, joint with DES-CORE):

- **Future.** `mark_F = F_model(t, T)`, the rule 3 forward with no basis.
  `B_F` starts at 0.
- **Perpetual** (listed only at `t_0`): `mark_P = I_t`, with `B_P` at 0.
- **Option.** The core kernel (section 6.8) on the rule 3 forward
  `F_model(t, T)` (index plus declared carry), with `sigma_mark` from the
  fundamental vol source (section 6.6). This holds for the options of a
  new expiry and for a strike that a refresh adds to a listed chain
  (section 3.9): the added strike takes the chain's regular forward at
  the next mark instant, like its neighbours.

Seeds are published in listing order (section 3.8): the new future, the
options of the new expiry, then refresh strikes.

The seed is a model mark and reads no book. It is published at the listing
instant in 2.7, before the collateral views of 2.8, and recorded like any
mark with branch `seed` (DES-CORE §2.2 rule 8). Collateral views (2.8)
and every arrival after `t` see it. The next regular mark replaces it.

## 6. Option mark forward and option marks

### 6.1 Settlement variable

`A_T = (1/N) * sum_{k=1..N} I(s_k)`. The `N` sample instants `s_k` are
defined in section 7. At time `t`, the samples with `s_k <= t` are fixed;
let `j` be their number and `m = N - j` the number still open. Let
`Abar_fix` be the mean of the fixed samples (0 when `j = 0`).

### 6.2 Forward curve

The three rules below (ADR 0004) produce a forward curve `f(t, u) = E_t[I(u)]`
for future instants `u > t`. The mark forward of expiry `T` is then:

`F_A(t, T) = (1/N) * [ sum_{k <= j} I(s_k) + sum_{k > j} f(t, s_k) ]`

It is exact for the fixed part, so it also defines `F_A` inside the window
(ADR 0002: "including TWAP observations already fixed once the window has
started").

### 6.3 Rule order

For each expiry `T` and each mark event:

1. **Same-expiry future listed.** `F_A(t, T) = mark_F(t, T)`. The mark
   already includes the fixings, so no further adjustment is needed. ADR 0004
   rule 1 says "mid of the same-expiry future". This design uses the
   future's mark (section 5), which is the smoothed and clamped impact mid
   and stays defined when the book is empty or crossed. It is still
   independent of option mids. This refines ADR 0004 rule 1 (decision P2,
   section 17); the smoothing parameters are declared and recorded in the
   manifest.
2. **Interpolation between listed futures.** Knots are `(0, 0)` and
   `(u_i, y_i)` for each listed future `i` with expiry `T_i` and `m_i > 0`
   open samples. A future with `m_i = 0` is excluded.
   - `y_i = ln(F'_i / I_t)` uses the open-part forward
     `F'_i = (N_i * mark_F,i - j_i * Abar_fix,i) / m_i`, so fixed samples do
     not enter the carry curve.
   - `u_i` is the mean time to its open samples,
     `(1/m_i) * sum_{k > j_i} tau(t, s_k^i)`.

   - `F'_i > 0` is required before taking `ln`. A future whose open-part
     forward is not positive is excluded from the knots at that mark event,
     and the event records the exclusion. This can happen only when its
     mark is far below its fixings.

   Then
   `f(t, u) = I_t * exp(y(tau(t, u)))`, with `y` piecewise linear in `tau`
   on the knot domain `[0, u_last]`. `u_last` is the abscissa of the last
   valid knot. `T_last` is the expiry of the future behind that last valid
   knot, not the last listed future.
   - If no valid knot remains besides `(0, 0)` (every future excluded by
     `m_i = 0` or `F'_i <= 0`), rule 2 does not apply and the expiry falls
     back entirely to rule 3.
   - Rule 2 applies to expiry `T` only when it lies strictly between spot
     and `T_last` (`T < T_last`) and no same-expiry future is listed
     (otherwise rule 1).
   - Required tests: (a) every future invalid, giving full rule 3 with
     branch recorded; (b) the last listed future invalid and an earlier one
     valid, so that `T_last` and `u_last` come from the earlier one and the
     later samples take the per-sample fallback below.
   - Per-sample domain check. An open sample with `tau(t, s_k) <= u_last`
     uses the interpolated `y`. One with `tau(t, s_k) > u_last` takes the
     per-sample fallback: the declared carry, extended from the last knot,
     `y(tau) = y_last + (r - q) * (tau - u_last)`. This fallback is
     continuous at `u_last`. It only arises when `t` is inside or close to
     the last future's own window. The mark event records how many samples
     used it (REVIEWER-2 E4).
   - The `(0, 0)` knot is the index itself (the spot point of the carry
     curve). This reading of "interpolation between listed futures" lets an
     expiry before the first future interpolate between spot and that
     future (decision P3, section 17).
   - Using the mean sample time as the knot abscissa is a first-order
     approximation of a TWAP forward. Its error is of order `(r - q)^2 * W^2`,
     negligible for `W` = 30 min.
3. **Index plus declared carry**, for expiries beyond the last future and
   whenever no future is listed:
   `f(t, u) = I_t * exp((r - q) * tau(t, u))`.

With evenly spaced samples, rule 3 has the closed form
`F_A = (1/N) * [ j * Abar_fix + I_t * sum_{k > j} exp(b * tau(t, s_k)) ]`, with
`b = r - q`. This is the adjustment from terminal forward to TWAP forward that
ADR 0004 asks M1 to define. Before the window, it differs from
`I_t * exp(b * tau(t, T))` by a factor of about `exp(-b * W / 2)`.

A forward implied from option put-call parity is never used for exchange
marks (ADR 0004). Agents may use any forward of their own.

**Rules under rolls (X-M3).** A future is "listed" for rules 1 and 2 at a
mark event when it is `Active` at that event: listed in sub-step 2.7 of an
earlier instant, and not yet settled. So:

- a future listed at `t` (2.7) carries only its seed at `t`. The chain of
  its expiry moves to rule 1, and it becomes a rule 2 knot, at the first
  mark event after `t`;
- a future that settles at `T` gave its last mark at `T` (2.3, with
  `m = 0`, so it is not a knot) and is in no later mark event. Its own
  chain settles in the same input;
- the forward of every option expiry is computed once per mark event, in
  ascending expiry order, after the futures and perp marks, and the event
  records its rule (1, 2 or 3), `T_last` and the count of samples on the
  per-sample fallback. Under `lifecycle.listing = grid` each forward is a
  taped output of its own, between the linear marks and the option marks;
  under `declared` it is recorded with each option mark, as in X-M2, so
  the R-M2 goldens keep their hashes.

Worked example, the calendar of sections 3.6 and 3.8, futures on
2027-01-01, 2027-01-08, 2027-01-29, 2027-03-26 and 2027-06-25 at `t_0`:

| Chain | Rule | Changes |
|---|---|---|
| 2027-01-29 | 1 from the first mark | its future is listed at `t_0` |
| 2027-01-02 | 2 | between the futures 2027-01-01 and 2027-01-08; after 2027-01-01 settles, between spot and 2027-01-08 |
| 2027-02-26 | 2, then 1 | no future until 2027-01-15T08:00, when the future 2027-02-26 is listed (section 3.8, example C); rule 1 from the next mark |
| 2027-09-24 | 3, then 1 | listed on 2027-01-13 beyond the last future (2027-06-25): rule 3, until the future 2027-09-24 is listed on 2027-02-12T08:00; rule 1 from the next mark |

Required tests (XM3-08): the rule of every chain is recorded at every
mark event of a run across examples A, B and C of section 3.8, and equals
this table; tests (a) and (b) of rule 2 hold with five futures; the
forwards are recorded in ascending expiry order after a roll has put ids
out of expiry order; a chain whose future is listed at `t` keeps its
previous rule in the collateral views of `t`.

### 6.4 `F_model`

`F_model(t, T)` is rule 3 applied to expiry `T`, with the fixings. It is used
only in futures marks (section 5), so the future-to-option dependency has no
cycle: rule 3 feeds futures marks; futures marks feed rules 1 and 2.

### 6.5 Option mark (Black-76 on the open part of the average)

Decompose `A_T = (j/N) * Abar_fix + (m/N) * Abar_open`. A call on `A_T` with
strike `K` is `(m/N)` calls on `Abar_open` with strike
`K' = (N * K - j * Abar_fix) / m`. Its forward is
`F' = (N * F_A - j * Abar_fix) / m`.

- If `m = 0` (after the last sample), the mark is `D * max(A_T - K, 0)` for a
  call and `D * max(K - A_T, 0)` for a put.
The branches below are evaluated in this order (REVIEWER-2 E4):

1. If `F' <= 0` (only possible when a rule 1 future mark sits far below
   the fixings), the open part carries no positive forward. The mark is
   the zero-volatility limit on `F_A`: call `= D * max(F_A - K, 0)`,
   put `= D * max(K - F_A, 0)`. Parity still holds, and the mark event
   records the branch.
2. Otherwise (`F' > 0`), if `K' <= 0`, the call is certainly in the money:
   call `= D * (F_A - K)`, put `= 0`.
3. Otherwise, Black-76, as follows.

Required test for this order: `F' = -20`, `K' = -10` and `m/N = 1/2`, so
`F_A - K = (m/N) * (F' - K') = -5`. Branch 1 gives call `= 0` and
put `= 5 * D`. Branch 2 would wrongly give call `= -5 * D`.

- Black-76: `C = (m/N) * D(t, T) * c'` and
  `P = (m/N) * D(t, T) * p'`, where the undiscounted prices are
  `c' = F' N(d1) - K' N(d2)` and `p' = K' N(-d2) - F' N(-d1)`, with
  `d1 = [ln(F'/K') + sigma^2 tau_eff / 2] / (sigma sqrt(tau_eff))` and
  `d2 = d1 - sigma sqrt(tau_eff)`.
- The discount `D(t, T)` runs over `tau(t, T)` to the payment instant `T`,
  not over `tau_eff`. `D` and `m/N` are applied in `Decimal`, outside the
  `f64` kernel (section 6.8).

The effective variance time of the open average, for open samples at
`u_k = tau(t, s_k)`, is

`tau_eff = (1/m^2) * sum_{i,k > j} min(u_i, u_k)`.

Before the window (`t <= T - W`; samples `s_k = T - W + k * delta`,
section 7), this is
`tau_eff = tau(t, T - W) + W * (N + 1)(2N + 1) / (6 N^2)`, which tends to
`tau(t, T - W) + W/3` as `N` grows.

`tau_eff` assumes one volatility `sigma` for all open samples. This is an
approximation: a term structure inside the window, or a volatility state
that moves between now and the window, is not represented.

This is a lognormal approximation of the average (ADR 0002: Black-76 "is the
conventional, approximate model for marks and IV; it is not an exact pricer
of a TWAP-settled payoff"). It is consistent across rules and exact in
three respects:

- **Put-call parity.** `C - P = D * (F_A - K)` for every `(j, K)`, so the
  exchange marks satisfy parity by construction, up to the rounding of the
  kernels.
- **Fixings.** Fixed samples enter as known values, not as variance.
- **Expiry.** The mark tends to the discounted payoff.

OptionStratLib's arithmetic Asian pricer (`pricing/asian.rs:109`,
Turnbull-Wakeman, at `ea531437`) prices a fresh average from inception. It
has no deferred window start and no fixings, so it is not used in v1;
upstream issue U4.

### 6.6 Mark volatility

`sigma` in section 6.5 is the mark volatility `sigma_mark(K, T, t)`. Its
source is declared per run (`option_mark.vol_source`), like the index:

1. `fundamental` (default, M2): a declared parametric surface driven by
   the fundamental process.
   `sigma_mark = sigma_atm(t, T) * clamp(1 + a * k + c * k^2, f_min, f_max)`,
   with `k = ln(K/F_A)` and
   `sigma_atm(t, T) = sigma_base(t) * (tau(t, T) / tau_ref)^beta`.
   - `sigma_base(t)` is the fundamental's volatility state (for example
     OptionChain-Simulator's `FactorRow.base_volatility`; inventory OCS,
     "Internal simulation types").
   - `a`, `c`, `f_min`, `f_max`, `tau_ref` and `beta` are run parameters.
     Defaults: `a = -0.1`, `c = 0.5`, `[0.5, 3.0]`, `tau_ref` = 30 days,
     `beta = 0` (flat).
   - This mark does not depend on any order book and cannot be manipulated.
     Divergence between marks and book mids is a measured research output.
2. `book` (X-M3): per-expiry surface from valid option mids, inverted
   through the same formula as section 6.5 with the core IV of section
   6.7, smoothed per strike, interpolated in total variance across
   strikes and checked for static arbitrage before it becomes the mark.
   An expiry whose surface fails a step below marks with `fundamental`
   at that mark event (section 6.6.5). The `fundamental` parameters are
   therefore required under both sources.

The design is decision D10 of `docs/plan/x-m3.md` (option b): a Xynthex
solver and surface in `xynthex-kernels` and `xynthex-core`, with
OptionStratLib as test oracle only (section 8.3 requirement 1; ADR 0010,
amended by XM3-05).

#### 6.6.1 Observations

At a mark event `t`, for each expiry `T` whose options take the
Black-76 branch of section 6.5 (`m > 0`, `F' > 0`), and for each listed
strike `K` with `K' > 0`:

1. **Side.** The out of the money side is observed: the put when
   `K < F_A`, the call when `K >= F_A` (the tie `K = F_A` takes the
   call). The other side is not used. In the money prices are dominated
   by intrinsic value, and their inversion is ill conditioned.
2. **Valid option book.** The book of that side, as left by arrivals
   with time `< t` (section 5), has both sides, a top-of-book size of at
   least `book_vol.min_qty` lots on each (default 1), and a spread
   `ask - bid <= book_vol.max_spread_rel * mid` (default 0.10), with
   `mid = (bid + ask) / 2` in exact `Decimal`. Impact prices are not
   used: option depth is thin and the top of book is what quoters
   publish.
3. **Undiscounted target.** `c* = mid / (D(t, T) * m/N)` in `Decimal`,
   rounded half to even to `decimals.iv_price` (default 12). This is the
   inverse of the scaling of section 6.5.
4. **Bounds.** With the intrinsic `i = max(F' - K', 0)` for a call and
   `max(K' - F', 0)` for a put, and the upper bound `u = F'` for a call
   and `K'` for a put, the target is valid only if
   `c* - i >= book_vol.min_time_value * F'` (default `1e-5`) and
   `c* < u`. Otherwise the strike has no observation at `t`, with reason
   `Bounds`.
5. **Inversion.** The core IV of section 6.7 on `(F', K', tau_eff, c*)`.
   A solver failure (section 6.7) leaves the strike without observation,
   with its reason.

The observation is `sigma_obs(K)`, rounded half to even to
`decimals.iv` (default 8).

#### 6.6.2 Per-strike smoothing and validity

Each listed option strike `(T, K)` keeps a state `(S, t_last)`, empty
at listing:

- A valid observation at `t` sets `S = sigma_obs` when the state is
  empty, and otherwise
  `S = S + alpha_v * (sigma_obs - S)`, with
  `alpha_v = 1 - 2^(-option_mark_interval / book_vol.half_life)`
  computed once at load time in `Decimal` with the software kernels of
  section 2.3, exactly as `alpha` in section 5 (default
  half-life 60 s). `S` is rounded half to even to `decimals.iv` after
  each update, and `t_last = t`.
- No observation leaves the state unchanged.
- At `t` the strike is **usable** when the state is not empty and
  `t - t_last <= book_vol.max_age` (default 30 s). A stale strike is
  treated as missing; its state is kept.
- The state is released when the expiry settles (section 9).

The smoothing uses the observation of the strike's out of the money
side only, so the side that is observed can change when `F_A` crosses
`K`. Both sides price the same `sigma` under parity (section 6.5), so
one state per strike is consistent.

#### 6.6.3 Surface of one expiry

Let `U` be the usable strikes of `T`, in increasing `K`. The expiry has
a surface at `t` only if `|U| >= book_vol.min_strikes` (default 3) and
`U` has at least one strike with `K < F_A` and one with `K >= F_A`.
Otherwise it falls back with reason `Quorum`.

- **Nodes.** `k_i = ln(K_i / F_A)` (the `Decimal` `ln` that the
  `fundamental` source uses) and total variance
  `w_i = S_i^2 * tau_eff`, both in `Decimal`.
- **Interpolation.** For `k_i <= k <= k_{i+1}`, `w(k)` is linear in `k`
  between the two nodes. Outside `[k_1, k_n]`, `w` is flat at the
  nearest node. Strikes are distinct, so the `k_i` are strictly
  increasing.
- **Mark volatility.** `sigma_mark(K) = sqrt(w(k) / tau_eff)`, with the
  `Decimal` square root, rounded half to even to `decimals.iv`. Calls
  and puts at `K` take the same value, so parity holds as in section
  6.5.

Flat wings keep a constant volatility beyond the outermost usable
strikes. It is the simplest extension that adds no slope the book did
not show; the checks of section 6.6.4 cover it, because they run on
every listed strike, inside and outside `[k_1, k_n]`.

#### 6.6.4 Static-arbitrage checks

Before the surface of `T` becomes the mark at `t`, it is checked on the
full listed grid of `T` with `K' > 0`, in increasing `K`:
`K_1 < ... < K_L`.

1. **Call prices.** `C_l` is the undiscounted call `c'` of the core
   `b76` (section 6.8) at `(F', K'_l, sigma_mark(K_l), tau_eff)`, in
   `Decimal`. Undiscounted prices and the open strikes `K'` are an
   increasing affine map of `K` and of the marks (section 6.5), so the
   checks hold equally for the published marks up to rounding.
2. **Monotonicity and slope.** For each consecutive pair,
   `s_l = (C_{l+1} - C_l) / (K'_{l+1} - K'_l)` satisfies
   `-1 - eps <= s_l <= eps`.
3. **Convexity (butterfly).** `s_l <= s_{l+1} + eps` for each
   consecutive pair of slopes.
4. **Calendar.** Expiries are processed in increasing `T`. Let `T_p` be
   the last earlier expiry whose surface passed at `t`. When both `T_p`
   and `T` are before their windows (`j = 0` for both), at every node
   `k` of either surface that lies in both node ranges,
   `w_T(k) >= w_{T_p}(k) - eps_w`. When either window is open, the
   calendar check for that pair is skipped and the mark event records
   it: inside a window the open-part variance is not comparable across
   expiries.

`eps = book_vol.arb_tol * F'` (default `1e-9`) and
`eps_w = book_vol.arb_tol` absorb the rounding of the kernel and of the
published values. All comparisons are on `Decimal`. A failure of any
check makes the whole expiry fall back with reason `Butterfly`,
`Slope` or `Calendar`; the first failing check in the order above and
its strike index are recorded. An expiry that falls back is not a
`T_p` for later expiries.

The checks cover the listed grid, which is the set of strikes a
participant can trade against the marks. They do not prove the
absence of arbitrage between grid points, which no listed contract can
exploit. The calendar check is exact for the terminal convention and
an approximation for TWAP options before their windows (`tau_eff`
differs from `tau(t, T)` by a term of order `W`, section 6.5).

#### 6.6.5 Fallback and records

An expiry that has no surface at `t` (`Quorum`), or whose surface fails
a check, marks every option of `T` at `t` with the `fundamental` source.
The fallback is per expiry and per mark event; the next event starts
again from the observations. Strikes of a surface that passed take the
`book` value; there is no mix of sources inside one expiry.

Each option mark event records, besides the branch of section 6.5, a
volatility branch `Fundamental`, `Book` or `BookFallback(reason)`, and
per expiry the number of observations, of usable strikes and of
solver failures by reason. These fields are encoded only under
`vol_source = book`. Under `fundamental` they are absent from the
encoding, so the option mark records, and the output hashes of every
`fundamental` run (the X-M2 goldens among them), keep their bytes.

The seed mark at listing (section 5.1) keeps the `fundamental` source,
because a just listed expiry has no observations.

#### 6.6.6 Parameters

`option_mark.vol_source` is `fundamental` or `book` and is a manifest
field of the initial config (CORE 10.2). Under `book`, the manifest also
declares `book_vol.min_qty`, `max_spread_rel`, `min_time_value`,
`half_life`, `max_age`, `min_strikes`, `arb_tol`, `sigma_max`, the
solver parameters of section 6.7 and `decimals.iv` and
`decimals.iv_price`. Validation rejects a manifest unless
`min_qty >= 1`, `0 < max_spread_rel`, `min_time_value > 0`,
`half_life > 0`, `max_age >= option_mark_interval`, `min_strikes >= 2`,
`arb_tol >= 0` and `sigma_max > 0`. All enter the manifest hash.

Manipulation: unlike `fundamental`, this source depends on option books,
so a participant who moves option mids moves marks and therefore
collateral. The validity test, the smoothing, the age limit and the
checks bound it; they do not remove it. Measuring it is a research
output, as the divergence between marks and mids is under
`fundamental`.

#### 6.6.7 Required tests (XM3-09)

1. **Solver path golden.** A fixed corpus of `(F', K', tau_eff, c*,
   v_max)`: at the money; deep out of the money with time value just
   above `min_time_value`; near intrinsic; `tau_eff` of one
   `option_mark_interval`; `c*` just below and at the cap (`AboveCap`);
   a case where the seed falls outside the bracket; a case that takes at
   least one bisection step; a case where `f == 0` is hit exactly. For
   each, the full path (every `v_n`, `f`, slope, step kind, and the
   result or failure) is serialized canonically and compared bit for bit
   against stored vectors on `x86_64-unknown-linux-gnu` and
   `aarch64-apple-darwin` in the cross-architecture job. Checking only
   the result does not satisfy section 8.3 requirement 2.
2. **Round trip.** Property test over `sigma` in `[0.01, sigma_max)`,
   moneyness in `[-1, 1]` and `tau_eff` up to one year: pricing with
   the kernel and inverting returns `sigma` within `1e-9` relative, or a
   typed failure only where the bounds of section 6.6.1 exclude the
   target.
3. **Oracle.** On the corpus, OptionStratLib's
   `calculate_implied_volatility` through the section 6.9 path agrees
   with the core IV to a declared tolerance (default `1e-6` relative,
   the oracle's own convergence). OptionStratLib is a dev-dependency
   only; `cargo tree` for `xynthex-core` and `xynthex-kernels` without
   dev-dependencies must not contain it.
4. **Observation.** Fixtures for: the side at `K < F_A`, `K > F_A` and
   the tie `K = F_A`; an invalid book (one side empty, spread too wide,
   size below `min_qty`), each leaving the state unchanged; a target
   below intrinsic plus `min_time_value` (`Bounds`).
5. **Smoothing.** A hand-computed EMA sequence with `alpha_v`, the first
   observation taken as is, rounding after each update, and staleness at
   `max_age` and one nanosecond beyond it.
6. **Surface.** Hand-computed linear interpolation in total variance
   between two nodes, flat extrapolation on both wings, and a `Quorum`
   fallback for too few strikes and for strikes on one side of `F_A`
   only.
7. **Checks.** A surface that passes; injected violations of the slope
   bound, of monotonicity, of convexity and of the calendar order, each
   falling back with the reason and strike index recorded; the calendar
   check skipped and recorded when a window is open; a failed expiry not
   used as `T_p`.
8. **Parity.** Under `book`, `C - P = D * (F_A - K)` for every marked
   strike, to the tolerance of section 6.5.
9. **Scenario.** A golden run with `vol_source = book`, its hashes
   stored and equal on both architectures, and replay equal to live.
   Not vacuous: the run contains at least one `Book` expiry mark and at
   least one `BookFallback` mark, so both paths reach the tape. A run
   with `vol_source = fundamental` keeps the X-M2 output hashes except
   for the added branch field, and the MR that adds the field explains
   the golden change.
10. **Manifest.** `option_mark.vol_source` and the `book_vol` parameters
    enter the manifest hash; each validation rule of section 6.6.6 has a
    rejecting fixture.

### 6.7 Implied volatility

The IV convention is the mark's: inversion in `sigma` of the section 6.5
price, with `(F', K', tau_eff, D)`. An IV under this convention is a
TWAP-convention IV. Before the window, it differs from a plain Black-76 IV
with `tau(t, T)` only through `tau_eff`.

With the `fundamental` vol source the core computes no IV: marks need
only `sigma_mark`, which is an input. Book IVs for agents and analytics
are computed outside the core, with OptionStratLib (section 6.9). The
`book` vol source (X-M3) is the only core consumer of IV, through the
core IV of `core-sequencer.md` section 8.5 in `xynthex-kernels`
(section 8.3 requirement 2). It solves for the total standard deviation
`v = sigma * sqrt(tau_eff)` on the undiscounted target `c*` of section
6.6.1, then returns `sigma = v / sqrt(tau_eff)`.

Failures, each recorded as the strike's reason at that mark event:

- `Bounds`: the target is outside the section 6.6.1 bounds (checked
  before the solver).
- `AboveCap`: `c*` is at least the price at `v_max = sigma_max *
  sqrt(tau_eff)` (`book_vol.sigma_max`, default 5.0).
- `NoConvergence`: the iteration cap is reached. With the bracket of
  CORE 8.5 this is not expected (bisection alone needs about 60 steps,
  CORE 8.5), but accepted Newton steps do not halve the bracket, so no
  bound on the mixed iteration is claimed. It is a typed failure, not a
  panic.

### 6.8 Core mark kernel

The core prices option marks with a Xynthex Black-76 kernel, not with
OptionStratLib (`core-sequencer.md` section 8.5). DES-CORE rule 5
(`core-sequencer.md` section 2.4) bans
`std` transcendental `f64` functions in the core. It allows `f64` only for
correctly rounded IEEE basic operations and `sqrt`, and transcendentals
only through the pinned `libm` crate, each golden-tested. OptionStratLib
0.23 does not meet that rule (section 8.2).

- **Formula.** The kernel computes only the undiscounted prices `c'` and
  `p'` of section 6.5 from `(F', K', sigma, tau_eff)`.
  - `ln(F'/K')` uses `libm::log`, and `N(x)` is
    `0.5 * libm::erfc(-x / sqrt(2))`.
  - Everything else uses IEEE basic operations and `sqrt`.
  - It takes no rate and computes no discount.
- **Inputs.** The inputs are published `Decimal` values, converted to `f64`
  with a deterministic software conversion.
- **Output.** `c'` and `p'` convert back to `Decimal`. Xynthex multiplies
  them by `D(t, T) * m/N` in `Decimal` (section 2.3, software `exp`) and
  rounds half to even to the mark decimals (section 2.2 rule 3).
- **Size.** It is about 30 lines with no state, so Xynthex owns it and does
  not wait for upstream U2.
- **Oracle.** OptionStratLib's `black_76` is the test oracle: on a fixed
  corpus, the kernel must agree with it to a declared relative tolerance
  (default `1e-12`). The bit-exact requirement applies to the kernel only.
  The declared tolerance is `1e-9`: OptionStratLib 0.24 is off by up to
  `3.4e-10` on the corpus, while the kernel matches an 80-digit series
  reference inside `1e-12`.

### 6.9 Mapping to OptionStratLib (b = 0): agents, analytics, oracle

Agents (DES-CORE tier `SamePlatform` until upstream U2 lands, DES-CORE
section 5.6), analytics and the section 6.8 oracle call OptionStratLib as
follows:

- **Price.** `black_76(&Options)` (`pricing/black_76.rs:108`) reads
  `underlying_price` as the forward. It discounts with `risk_free_rate`
  over the same time it receives (`black_76.rs:156-174`). Passed `tau_eff`
  and `r`, it would discount over `tau_eff` rather than `tau(t, T)` and
  break the parity of section 6.5. So call it undiscounted:
  - inputs: `underlying_price = F'`, `strike_price = K'`,
    `risk_free_rate = 0`, `implied_volatility = sigma`,
    `quantity = contract_size = 1`, `option_type = European`, and the time
    as below;
  - this returns `c'` or `p'`; multiply it by `D(t, T) * m/N` in `Decimal`.
- **IV.** OptionStratLib's solver inverts Black-Scholes only (inventory:
  "It inverts Black-Scholes prices only"). Black-76 is Black-Scholes-Merton
  with cost of carry `b = 0`.
  - Undiscounted with `r = 0`, Black-76 is Black-Scholes with
    `risk_free_rate = 0`, `dividend_yield = 0` and
    `underlying_price = F'`.
  - Call `OptionPricing::calculate_implied_volatility` on the undiscounted
    target `price / (D(t, T) * m/N)`.
  - Both rates are zero, so this path places no sign condition on `r`
    (section 13).
- **Time.** Pass `expiration_date = ExpirationDate::Days(tau_eff * 365)`,
  never `ExpirationDate::DateTime`. In `expiration_date` 0.5.0,
  `get_years()` for `DateTime` calls `get_years_with_convention`, which reads
  `Utc::now()` (`src/convert.rs:22-33,59-67`). It ignores the thread-local
  `set_reference_datetime` (`src/lib.rs:62-72`), which only `cmp.rs:82` and
  the `Days` date resolution (`convert.rs:133`) read. `get_days()` on
  `DateTime` sets that thread-local reference (`convert.rs:81`), which is
  hidden state between calls. Xynthex never calls `get_days()` on
  `DateTime`. The `Days` path of `get_years` computes
  `days.to_f64() / 365.0` (`convert.rs:61-63`). That path uses only `f64`
  basic operations, which are correctly rounded IEEE operations and
  therefore deterministic, at the cost of about 1e-16 relative precision.
  Upstream issue U5 adds an explicit year fraction.

## 7. TWAP sampling and window boundaries

- Window: `(T - W, T]`, `W` default 30 min (ADR 0002), the same for the
  future and the options of expiry `T`.
- Sampling interval `delta` (default 1 s). Validation requires `W / delta`
  to be an integer `N`, and `delta` to be a multiple of `index_interval`, so
  that every sample instant has an index update.
- Sample instants `s_k = T - W + k * delta`, for `k = 1..N`. The window is
  open on the left and closed on the right. The last sample is the index
  published at `T`, and settlement at `T` runs after that fixing in the
  same-instant order (section 14).
- Each fixing sees the fundamental at `s_k` and books as left by arrivals
  with time `< s_k` (section 4). The halt at `T` runs before arrivals at
  `T`, so no order trades at `T`.
- At each `s_k`, the sequencer records a fixing `(T, k, I(s_k))`, a
  sampling step. This is the only source of fixed values for marks and
  settlement.
- `A_T` is the exact `Decimal` sum of the `N` samples divided by `N`,
  rounded half to even to the index decimals.
- A stale index (section 4) is still a sample: the published value at
  `s_k` is used as is. The staleness counters in the settlement record make a
  manipulated or frozen window visible.
- Across runs (ADR 0025 addendum): a `serve` run continued inside a
  window starts it from the count and exact sum of the samples the runs
  before it fixed, recorded in its manifest. The samples no run fixed
  (the run's start, and the seconds a stop skipped) are the index the
  previous run ended at, the run's initial index. `A_T` is then the exact
  sum of the carried sum and the run's fixings over `N`, rounded once.

## 8. Black-76 and the f64 determinism requirement

### 8.1 Where marks matter

Option marks drive unrealised PnL, collateral (section 11), and therefore
order acceptance, which is in the tape. The M2 exit criterion is identical
tape hashes on x86_64 Linux and aarch64 macOS (vision section 7). Every
pricing call inside the core must therefore be bit reproducible across both
targets.

In-process agents also price options, and their orders are in the tape.
DES-CORE handles them with determinism tiers (`core-sequencer.md` section
5.6). An agent on OptionStratLib kernels is `SamePlatform`: re-simulation
is exact on one target triple, and tape replay is exact everywhere. The M2
cross-platform run needs either `CrossPlatform` agents or agents whose
pricing passes the golden test of section 8.3.

### 8.2 `f64` touch points on the b = 0 path (OptionStratLib 0.23)

| Step | `f64` use | Cross-platform status |
|---|---|---|
| `N(x)` in every price and Greek | `big_n` converts to `f64` and calls `statrs::Normal::cdf` (`kernels.rs:385-420`); statrs 0.19.1 `erf` uses `f64::exp` and `f64::ln` (`src/function/erf.rs:671,697,703`) | not guaranteed |
| IV seed | Brenner-Subrahmanyam, `f64` `sqrt` and division (`iv_solver.rs:148-156`) | deterministic (correctly rounded IEEE operations) |
| Newton slope | vega in `f64` with `exp` and `sqrt` (`iv_solver.rs:189-203`) | not guaranteed |
| Time | `ExpirationDate::Days` to years, `f64` division (section 6.9) | deterministic |

Rust's standard library documents `f64::exp` and `f64::ln` as having
non-deterministic precision: it may vary by platform and Rust version,
because they call the platform's math library. One ulp of difference in
`N(d)` can move a mark across a rounding boundary. One ulp in the vega can
change the Newton path, and so the final `sigma`. The whole IV iteration is
affected, not only its result.

### 8.3 Requirements

1. **Core.** Marks use only the section 6.8 kernel, under DES-CORE rule 5:
   - `libm` is pinned;
   - golden vectors cover price, `N(x)` and `tau_eff`, including
     near-intrinsic, deep out-of-the-money, `tau_eff` close to 0 and
     `K' <= 0` cases;
   - the vectors are compared bit for bit, in canonical `Decimal`
     serialization, between `x86_64-unknown-linux-gnu` and
     `aarch64-apple-darwin` in CI. A mismatch blocks merge.

   No OptionStratLib pricing call runs in the core in v1. The same rules
   apply to the fundamental process kernel (section 2.3), whose golden test
   is DES-CORE's: driving the kernel from a fixed Xynthex stream gives a
   fixed path.
2. **Core IV (X-M3, `book` vol source).** The full IV iteration (seed,
   Newton steps with their slope, bisection fallback, termination) must be
   on the allowlist and golden-tested as a whole. Golden-testing only the
   result is not enough, because one ulp in the slope can change the path.
   Decided by XM3-05 (D10 option b): a Xynthex solver on `libm` in
   `xynthex-kernels` (CORE 8.5). OptionStratLib's solver is the test
   oracle only, through the section 6.9 path.
3. **OptionStratLib for agents (upstream golden test, DES-CORE UP-3).**
   - Scope: the same corpus over `black_76` and Black-Scholes prices, every
     Greek agents use, `big_n`, and the full IV iteration on the b = 0 path
     of section 6.9.
   - Target: this lifts OptionStratLib-pricing agents from `SamePlatform`
     to `CrossPlatform`.
   - Caveat: with `std` `exp` and `ln` (section 8.2), passing on both
     targets is evidence, not a guarantee. The guarantee is U2 (DES-CORE
     UP-5, `libm` backend).
4. **Pins.** The following are pinned exactly and recorded in the manifest
   (vision M1 requirement 1; DES-CORE manifest "Dependencies"):
   - `libm` and `rust_decimal`;
   - `optionstratlib` 0.23.x and `statrs` 0.19.1 for agents;
   - the toolchain in `rust-toolchain.toml`, because the platform math
     library binding can change with the Rust version.
5. **Rounding at publication** (section 2.2 rule 3) reduces exposure. It
   does not replace the golden tests: a value near a rounding boundary can
   still flip.
6. **Outside the tape.** Code that never reaches the tape (frontend
   analytics, offline research) is exempt.

## 9. Settlement and exercise

At each expiry `T`, steps 1 to 5 below run at `T` in DES-CORE sub-step
2.6 (section 14), and step 6 runs in 2.7. Step 2.6 comes after the last
TWAP fixing at `T` (2.2) and after funding at `T` (2.5), and before any
arrival at `T` (class 3).

1. **Halt.** Trading in every instrument of expiry `T` stops (status
   `Settling`; Option-Chain-OrderBook's `InstrumentStatus` has it, inventory
   "Instrument status"). Every resting order is cancelled (scoped mass cancel)
   and the cancels are recorded.
2. **Settlement price.** `A_T` is computed from the `N` recorded fixings,
   the last taken at `T` (section 7). A settlement record is written: `T`,
   `A_T`, `N`, a hash of the fixings, and the staleness counters.
3. **Futures.** Each position (`Q` lots, `Qc` contracts) closes against the CCP at `A_T`. Realised
   PnL is `Qc * M * A_T - basis` (section 10.3), rounded per account (section
   2.2 rule 4).
4. **Options.** Exercise is automatic, strictly in the money: a call when
   `A_T > K`, a put when `A_T < K` (ADR 0002). The CCP pays the holder
   `Qc * M * max(A_T - K, 0)` for a call, or `max(K - A_T, 0)` for a put, and
   collects the same from the writer (signed `Qc`). At-the-money and
   out-of-the-money options expire worthless. The option's basis is
   released to realised PnL.
5. **Close.** Positions of expiry `T` are closed: `Q` and `basis` become 0,
   and each position keeps its `realised`, `fees` and `funding` counters.
   The status moves to `Expired`.

Steps 3 to 5 are one atomic ledger input per instrument (`Settle`), applied
in instrument id order. All instruments of one underlying and expiry settle
at the same `A_T`, used as published and not moved to the tick grid. There
is no settlement fee. Exercise and futures settlement cash enter the ledger
only through `Settle`, so no settlement cash moves without the positions
closing. A settled instrument takes no fill and no second settlement, and a
fill of a dated instrument at or after its expiry is rejected (section 14:
no order trades at `T`).
6. **Roll (X-M3, `lifecycle.listing = grid`).** In sub-step 2.7 at the
   same `T`: the new option expiry and, when a future settled, the new
   future are listed with their seed marks, in the order and by the rules
   of section 3.8, so 8 option expiries and 5 futures stay listed. The
   strike refresh due at `T` follows in the same input (section 3.9).

After step 5 and before step 6, still in 2.6, the state of each expired
instrument is released (section 3.10).

Physical delivery, early exercise and American style are out of v1 (ADR 0002).

## 10. Ledger

The ledger is the clearing layer of vision 4.5: matching engines hold no
balances.

### 10.1 Accounts

| Account | Holds |
|---|---|
| one per participant | USDC and XYZ balances, positions, PnL counters |
| `CCP` | counterparty of futures and perp realisations, funding, option exercise and futures settlement; absorbs rounding residuals (section 2.2 rule 4) |
| `FEES` | fee income; pays maker rebates |
| `EXTERNAL` | source of initial endowments (negative balances) |
| `INSURANCE` | the insurance fund (ADR 0014): receives its declared endowment at `t_0` (section 10.5) and pays the insurance draws of a liquidation (section 11.4). Unused in M2 |

Participants map one-to-one to the `user_id: Hash32` on their orders
(inventory OrderBook-rs, "Accounts").

**Invariant (M2 exit criterion "ledger reconciles to zero").** For each
asset (USDC, XYZ), the sum of all balances, system accounts included, is
exactly 0 after every core input (DES-CORE `core.apply`).

**Insurance fund (ADR 0014).** The fund is a core ledger account: the
fund and auto-deleveraging stay in the core, and margin-rs books
nothing.

- v1 has one inflow, the endowment of section 10.5. No fee or
  liquidation fee funds it.
- A draw is one journal entry with cause `InsuranceDraw` (section
  10.2). Every draw is a `min` against the balance, so the balance
  never goes negative.
- **Earmark.** When auto-deleveraging runs for an account `L` that
  holds sellable XYZ, its postponed draw `X - Y` (section 11.4) is
  earmarked: a reserved part of the balance, kept as core state per
  account, outside the journal, with no journal entry. In section 11.4
  and in DES-CORE 8.3.4, `INSURANCE` means the **free balance**: the
  ledger balance less the earmarks. No other draw or loss budget can
  use an earmarked amount. The draw of `L` takes its earmark first.
  The earmark is released when that draw is made or when `L` is
  `Recovered`; any part the draw does not need returns to the free
  balance. Each change is taped as `InsuranceEarmark` (account, amount,
  set or released).

### 10.2 Journal

Every cash or asset movement is a balanced entry
`(seq, t, cause, asset, debit_account, credit_account, amount, refs)`.

- `cause` is one of `Endowment`, `SpotTrade`, `Premium`, `Fee`, `Rebate`,
  `Realise`, `Funding`, `Exercise`, `FuturesSettlement`, `InsuranceDraw`,
  `Adl`. The last two are added by ADR 0014:
  - `InsuranceDraw`: debit `INSURANCE`, credit the liquidated account;
    `refs` holds the account;
  - `Adl`: each side of an auto-deleveraging close, settled against the
    CCP, and the top-up entry from the CCP of a fully allocated close
    (section 11.4). A close is not a book trade.

  The fills of liquidation orders use the existing causes. An earmark
  (section 10.1) is not a movement and has no entry.
- `refs` holds the fill id, the funding instant, or the instrument and
  expiry of a settlement. R-M2 run directories persist the journal as
  `outputs.xt` frames of kind 2, after the output lines of each input; the
  endowments are stored with the first input and keep their own `seq`.
- Entries are emitted in the deterministic order of section 14 and are part
  of the tape.

### 10.3 Positions and PnL

Per `(account, instrument)`:

- `Q` (`i64` lots, signed) and `basis` (`i128` quanta: the signed cash
  value of the open position at entry prices);
- counters `realised`, `fees`, `funding` (`i128` quanta, cumulative).

Fill handling, for a fill of `n` lots at `p` ticks:

- Signed fill cash is `-p * n * k_cash` for a buy and `+p * n * k_cash`
  for a sell. A fill that opens or extends the position subtracts its signed
  fill cash from `basis` (a buy raises it, a sell lowers it).
- A fill that reduces the position releases a proportional share of the
  basis: `released = round_half_even(basis * n / |Q|)`. On a full close the
  whole remaining basis is released, so per-trade rounding never
  accumulates. The realised amount is `fill cash - released`.
- A fill that flips the sign is split into a close and an open.

Cash per kind:

| Kind | Cash at fill | Realisation |
|---|---|---|
| Spot | buyer pays USDC, seller delivers XYZ (DvP) | `realised` is analytical only; cash has already moved |
| Option | full premium buyer to seller | `realised` analytical until expiry; exercise cash at `T` (section 9) |
| Future, perp | none | on reducing fills, `realised` is paid between the CCP and the account in USDC |

Valuation uses contracts: `Qc = Q * lot` (section 1). With the default
`lot = 1` for futures, perp and options, `Qc = Q`. A required ledger test
uses `lot != 1`, for example `lot = 10`, `Q = 1`, `M = 1`, `mark = 100`.
Then `Qc = 10` and the position notional is `Qc * M * mark = 1000` USDC.
Each flow must be built on `Qc` (REVIEWER-2 E1):

- `upnl` uses that notional against `basis`;
- IM and MM are their rate times that notional, for example 100 USDC at
  10 %;
- funding is that notional times the rate;
- settlement and exercise are `Qc * M` times the price or the payoff.

Unrealised PnL at mark `m`: `upnl = round_half_even(Qc * M * m / c_q) - basis`,
with `m` the published mark of section 5 or 6.

Equity: USDC balance, plus XYZ balance at `I_t`, plus `upnl` on futures and
perps, plus the option marks of long positions, minus those of short
positions.

Legs (ADR 0028): an account in hedge mode also keeps, per derivative, a
long and a short leg with the same fields, `long.q + short.q = Q`. A fill
goes to the leg its order names, by the rules above; funding and
settlement are computed for the long leg and the short leg takes the rest
of the net amount. The legs move no cash and no rule of margin, admission,
liquidation or ADL reads their amounts.

PnL decomposition for vision 6 (spread, inventory, hedge, funding) is
computed by analytics (M5) from the journal. The ledger supplies, per fill,
the mark at fill time and the aggressor side, so that edge
`(mark - price) * side` is available.

### 10.4 Fees

Fees are charged by the ledger, not by the books. Each book's
`FeeSchedule` is set to `(0, 0)`. The reasons:

- OrderBook-rs computes fees on its raw `u128 * u64` notional, without the
  multiplier (`trade.rs:187-197`).
- It returns them only as `TradeResult` totals (inventory: "Fees are per
  book, not per account or tier").
- Charging in both places would double count.

Per instrument, a fee schedule `(maker_bps, taker_bps, basis)`:

- `basis = notional` (spot, futures, perp): `fee = trunc(cash_notional * bps / 10_000)`,
  where `cash_notional = p * n * k_cash`.
- `basis = underlying_capped` (options, default; exchange style):
  `fee = trunc_to_quanta(min(bps * I_t * contracts * M / 10_000, cap * premium))`.
  - It is computed in `Decimal` USDC and truncated toward zero to cash
    quanta.
  - `contracts = n * lot`, and `premium = p * tick * contracts * M`.
  - `I_t` is the index published at the fill instant. `bps` and `cap` are run parameters, so a
  deep out-of-the-money option pays at most `cap` of its premium. Option
  fees are non-negative (no option rebates in v1). The alternative
  `basis = premium` (the `notional` formula on the premium cash) is a
  declared option.
- A negative `maker_bps` is a rebate, paid from `FEES`.
- Defaults: spot and futures `(-1, 5)`; perp `(-1, 5)`; options
  `(3, 3)` bps of underlying notional with `cap` = 12.5 % of premium.
- Taker tiers (feat/arb-packages): an account may be put on a taker tier
  of `t` bps (`Ledger::set_taker_tier`). When it takes and `t` is below
  the instrument's `taker_bps`, its fee is the formula above with `t` in
  place of `taker_bps`, on the same basis (an option's cap included); as
  maker it pays the schedule. The tiers are configuration, as the
  participants: the host sets them on the genesis ledger and on the one a
  checkpoint is restored over, and the checkpoint does not carry them.
  The maximum taker fee of admission and of the liquidation sale stays
  the schedule's, an upper bound for a tiered account. Only the live
  taker population's arbitrage desks have one (1 bp,
  `TakerProfile::arbitrage`, `docs/design/scenarios.md`); the published
  schedules and every external account are unchanged. Other per-account
  tiers are a later extension.

Publication (XM8-14): the run's schedules are on the wire (the WS
`welcome` and `GET /api/v1/run` `economics`, gateway 13.8.1), and every
fill report carries the fee charged to its side (`fee` in quanta, as
computed here, a rebate negative). A client then shows a fill's cash
after its fee exactly: for a future or perpetual, the realised amount of
10.3 (the released basis rounded half to even) less the fee. Showing the
gross realised PnL rounded to cents instead can differ from the cash
that moved by a cent (a gross 0.085 shows 0.09 when the cash moved by
0.079958).

### 10.5 Endowments

At `t_0`, each participant receives its declared USDC and XYZ from
`EXTERNAL` (manifest). v1 has no deposits or withdrawals during a run.

The manifest also declares `insurance.endowment_usdc >= 0` (ADR 0014).
It is posted at `t_0` as an `Endowment` entry from `EXTERNAL` to
`INSURANCE`.

## 11. Minimal M2 collateral contract

Full margin, liquidation and portfolio netting are margin-rs, in M3. M2
needs only enough to keep the ledger sane and to give margin-rs a stable
interface (vision M1 requirement 2).

**X-M3 (ADR 0014).** This section now also states the X-M3 design. The
core ledger stays authoritative and the core stays the admitter. The
core calls pure margin-rs functions synchronously for two things only:
the margin rule of section 11.2 and the liquidation plan. The trigger,
the spot sale, the insurance fund and auto-deleveraging are the core's
(section 11.4; DES-CORE 8.3.4). What is labelled "M2 rule" below is
kept as the X-M2 behaviour and as the fallback rule.

### 11.1 Read interface (what margin-rs will consume)

Per account, after each mark event, a `CollateralView`:

- `cash_usdc`, `xyz`, `equity` (section 10.3);
- `collateral = cash_usdc + sum(upnl of futures and perps) - sum(option marks of short positions)`.
  In v1, XYZ and long options count as zero in `collateral`: they are
  equity. XYZ earns no margin credit for admission or margin (ADR 0014,
  D6), and a liquidation sells it (section 11.4). Long options earn no
  credit under the M2 rule; under the scenario rule of section 11.2
  they offset scenario losses in `im` and `mm` (ADR 0014, which amends
  "no margin credit" for them), while `collateral` stays this figure.
- `im` and `mm` from the rule of section 11.2 that `margin.rule` names;
- `state`, one of:
  - `Healthy`;
  - `ReduceOnly`, when `collateral < mm`;
  - `Default`, when `cash_usdc < 0` after a mandatory debit, or when
    `equity < 0`. The view carries the recorded `debt = max(0, -cash_usdc)`.

  `Default` is `ReduceOnly` plus a block on any new opening. The state is
  recomputed at each collateral view (2.8) and after every mandatory debit.
  An account leaves `Default` only when `cash_usdc >= 0` and
  `collateral >= mm`. v1 has no deposits, so the only way out is through
  risk-reducing trades and their realised PnL, and, from X-M3, through
  a liquidation: its orders, an insurance draw or auto-deleveraging
  (section 11.4).
- `in_liquidation` (ADR 0014): a flag, set when the account is first
  due (section 11.4) and carried in the view until the liquidation
  ends. `Healthy`, `ReduceOnly` and `Default` keep their meaning and
  transitions. `collateral == mm` is healthy. The state recomputed
  after a mandatory debit never triggers a liquidation by itself: the
  next 2.8 view does, so `ReduceOnly` is the state of an account
  between a breach and that view.

For margin-rs (N-MG1) the view is exported with `im`, `mm`, `state` and
`debt`, and with the account's positions and reservations at the same
`seq`. margin-rs never writes balances (ADR 0009).

### 11.2 Margin rules (M2 rule and scenario rule)

From X-M3 the admission and margin rule is the **scenario portfolio
rule** stated at the end of this section (ADR 0014, D4). The manifest
names the rule in force as `margin.rule`. The futures, perp and short
option formulas and the per-position rounding below are the M2 rule:
they stay as the X-M2 behaviour, as margin-rs `linear-im/1` for linear
positions, and as the D4 fallback. The cash checks for spot and long
options, the risk-reducing exception and the mandatory debits hold
under both rules.

- Spot: a buy needs `available_usdc >= cash + max taker fee`. A sell needs
  `available_xyz >= n * lot`. "Available" subtracts reservations for the
  account's resting orders on the same side.
- Long option: `available_usdc >= premium + fee`.
- Futures and perp (M2 rule): `im = im_rate * |Qc| * M * mark` (default 10 %),
  `mm = mm_rate * ...` (default 5 %).
- Short option (M2 rule): `im = |Qc| * M * max(opt_im * I_t - OTM amount, opt_floor * I_t)`
  (defaults 15 % and 10 %; the mark itself is already deducted from
  collateral), `mm` = 75 % of `im`.
- Rounding (M2 rule): per position, up, once, to cash quanta; account totals are
  exact sums (section 2.2 rule 6, ADR 0009).
- **Pre-trade check, risk-increasing orders.** An order is accepted only if
  `collateral >= im` once the order is assumed fully filled, with the
  account's resting risk-increasing orders also counted as filled and the
  order's maximum fee deducted. Otherwise it is rejected with reason
  `InsufficientCollateral`, recorded in the tape. Only `Healthy` accounts
  may send them.
  - Under `xynthex-m2/1` (preserved for historical replay of sealed runs),
    resting buys and sells on the same instrument net into a single projected
    position `q + buys - sells` and a single net cash delta.
    It is unsound for an order far from the mark (QA N25): filling every
    order at its limit and valuing the position at the mark credits a bid
    under the mark (an offer over it) with `|mark - limit|` per contract,
    a gain that pays the order's own initial margin once it is 10 % away
    (the `im` rate). That gain does not exist when the order fills: a bid
    at half the mark fills when the market has come down to it. A live
    run may not use it.
  - Under `xynthex-m2/2`, each instrument line bounds initial margin
    independently across buy and sell extremes,
    `im_line = max(im(q), im(q + buys), im(q - sells))`, and bounds
    collateral loss against the mark per order as `sum max(0, d_o)`
    without offsetting opposite-side gains (with short options `q < 0`
    also bounded by `max(0, sum_buy_cash - value(|q|, mark))` when
    `buys > |q|`), keeping `RES` separate for cash-funded buys. A
    resting order thus always takes the initial margin of its filled line
    at the mark: a favourable limit (a bid under the mark, an offer over
    it, an option sold over its mark) never lowers the requirement, and
    an unfavourable one adds its loss `d_o`.
  - `xynthex-m2/3` is `xynthex-m2/2`'s admission, and at each collateral
    view (class 2.8) every account whose view is not `Healthy` loses its
    resting orders that are not risk-reducing, before liquidation is
    scheduled: cancelled with reason `ReduceOnly`, by account, instrument
    and `OrderId`. Kept, in `OrderId` order: a spot sell (covered by
    the XYZ held) and an order that passes the per-instrument test of the
    risk-reducing exception below against the position and the reducing
    orders kept before it. A fill of a resting order is never checked
    again (the maker's fill is the taker's too, and the match cannot wait
    for a margin test), so without this cancel an order admitted at
    the marks of then would still fill after the marks moved the account
    below `mm`, deepening a loss the account may only reduce; with
    liquidation off (the `serve` presets) nothing else cancels it. It is
    the `serve` default from 1.2.23 to 1.2.25.
  - `xynthex-m2/4` (QA N32) is `xynthex-m2/3` with a loss test, since the
    risk-reducing exception below let an account trade at any price: it
    could buy back a worthless short option at 7,825.73 from another
    account of the same user, end below zero and be liquidated, and the
    insurance fund paid the other account.
    - The loss of an order is `d_o`, what it loses against the mark if it
      fills at its limit, at least 0 (spot against the index, a spot sell
      0). A risk-reducing order at the mark or better loses nothing and
      passes in every state.
    - Otherwise it is admitted only if
      `room - sum of the losses of the resting orders - loss - max_fee >= 0`,
      with `room` the collateral, else `InsufficientCollateral`. Every
      resting order counts, also a risk-increasing one: the same
      collateral does not pay two losses. For the sale of a long option
      `room` is the equity, because collateral counts a long option as 0:
      its sale only raises collateral, and the equity is what a sale under
      the mark gives away.
    - A market order, an IOC or a FOK that does not fit is clipped to the
      worst price the account can pay, which its `Accepted` limit shows.
      The remainder is cancelled `IocRemainder`; if nothing is in reach, or
      a FOK is left short, it is rejected `InsufficientCollateral`. A GTC
      order is refused, and so is a replace, which keeps the order as it
      was.
    - At each collateral view, in every state, the resting orders are taken
      in `OrderId` order and each whose loss no longer fits beside those
      kept is cancelled `ReduceOnly`. A resting order's fill is not
      checked again, so a bid over a mark that has fallen would otherwise
      be hit at a loss nobody can pay.
    - Liquidation orders do not take the test.
    - Inside the price bands (ADR 0027) a linear reduction loses at most
      5 % of the notional and releases as much maintenance margin, and the
      buy back of a short option worth less than half the index loses at
      most 5 % of the index and releases at least 7.5 %: neither leaves an
      account further below maintenance than its fee.

    It is the `serve` default (`scenario.margin_rule` absent or `m2_v4`;
    `m2_v3` and `m2_v2` may be named; `m2` is refused). `xynthex-m2/1`,
    `/2` and `/3` stay for the runs recorded under them, which replay as
    they ran from their manifests.
  - Under the scenario rule the test is the admission inequality given
    below, which nets positions and orders.
- **Risk-reducing exception (REVIEWER-2 E3).** An order on instrument `i` is
  risk-reducing when all of the following hold:
  - its side is opposite to `Q_i`;
  - its size is at most `|Q_i|` minus the account's resting risk-reducing
    orders on `i` (the reservation), so no combination of fills can flip
    or extend the position;
  - it is not a spot buy or a long option purchase. Those open positions,
    and keep their own cash check above.

  A risk-reducing order is accepted in every state (`Healthy`,
  `ReduceOnly`, `Default`) without the `collateral >= im` test. Under the
  per-position rule `xynthex-m2/1` that is because it can only lower
  `im`. Under the scenario rule of ADR 0014 section 6 it can raise `im`
  through netting, so the exception also needs the netted test below
  (XM3-13b). Its fee is still charged and may deepen a negative
  cash balance. Buying back a short option pays its premium from cash on
  the same terms. Under `xynthex-m2/4` and the scenario rule the order must
  also pass the loss test above (QA N32).

  Required test: collateral 40, IM 100 with an open position. An order
  halving the position (post-fill IM 50, still above collateral) is
  accepted. An order of the same size on the opposite side, which would
  open a new position, is rejected. XM3-13 restates this test for the
  scenario rule (ADR 0014 section 7). A risk-increasing order from an
  account that is not `Healthy` is refused with the reason `ReduceOnly`
  (gateway.md 12.1, S1 31; XM6-20).
- **Mandatory debits (REVIEWER-2 E2; coordinator decision).** Settlement
  (section 9), exercise of short options, funding (section 15) and realised
  losses on futures and perp are always booked in full, whatever the cash
  balance. They are never rejected, deferred or reduced.
  - Fees on any fill, funding, settlement, exercise and realised losses
    may push `cash_usdc` negative. The account then enters `Default`
    (section 11.1). The debt is the journal entry itself, a debit of the
    account against the CCP, so the ledger stays zero-sum. The
    `CollateralView` reports it as `debt`.
  - The counterparty (CCP) has paid the other side in full, so the CCP
    balance carries the shortfall. The zero-sum invariant (section 10.1)
    and the journal are preserved.
  - A `Default` account may send only risk-reducing orders.
  - M2 rule: no liquidation in M2, and the CCP carries any shortfall.
    From X-M3 (ADR 0014) an account whose view is not `Healthy` is
    liquidated in sub-step 2.9 (section 11.4). The shortfall is covered
    by the insurance fund, and by auto-deleveraging when the fund is
    exhausted; there is no socialised loss. Only an `Uncovered`
    remainder stays in `debt` and in the CCP shortfall. The plan is
    margin-rs; the fund and auto-deleveraging are the core's.

**Scenario portfolio rule (X-M3, ADR 0014 section 6).** Its proposed id
is `xynthex-scenario-pm`, version 1, to be fixed by the margin-rs
release that carries it. It replaces the futures, perp and short option
formulas above.

- **Split.** The core computes the scenario marks, because option
  repricing needs the `libm` kernel of section 6.8 and margin-rs denies
  binary floats. margin-rs receives values only and does the netting,
  the maximum, the floors and the rounding. The core stays the
  admitter (ADR 0008). For speed (XM4-00), admission and the collateral
  views compute the same exact figures in fixed-point integers where
  every margin-rs result is provably exact, and ask margin-rs elsewhere
  (ADR 0014, row "Split", gives the conditions): a rule margin-rs
  accepts (cash scale at most 18, rates in [0, 1], no empty grid), every
  margin-rs validation passing, a product scale of at most 28 and every
  sum below `2^96` at that scale.
- **Scenarios.** The manifest declares three vectors of exact decimals.
  Defaults: `im` price moves `[-0.10, -0.05, 0, 0.05, 0.10]`; `mm` price
  moves `[-0.05, -0.025, 0, 0.025, 0.05]`; volatility moves
  `[-0.25, 0, 0.25]`. A scenario `s` is a pair `(x, v)`, indexed by
  price ascending, then volatility: 15 for `im` and 15 for `mm`.
  - A linear position uses no scenario mark: its loss is the exact
    product `-Qc * M * m * x`.
  - An option is repriced by the section 6.8 kernel with its forward
    times `(1 + x)` and `sigma_mark` times `(1 + v)`. Only that value
    `m_s` is rounded, half to even to the mark decimals. It is never
    published and never replaces a mark.
- **Requirement.** For scenario `s`, exactly: `R_s` is the sum of
  `-Qc * M * m * x` over futures and perps, plus the sum of
  `Qc * M * (m - m_s)` over short options, less the sum of
  `Qc * M * m_s` over long options. Long options therefore offset
  scenario losses. Then
  `im = round_up(max(0, max_s R_s) + F + G)` over the `im` scenarios
  with the `im` floors, and `mm` likewise over its own scenarios with
  the `mm` floors. A tie on the worst scenario takes the lowest index.
  `collateral` stays the section 11.1 figure.
- **Floors.** Each floor rate is declared separately for `im` and `mm`,
  the `mm` default at half the `im` one.
  - Short option floor: `F = rate * I_t * M * short contracts`, with
    `pm.short_option_floor_im` default 1 % and
    `pm.short_option_floor_mm` default 0.5 %.
  - Linear spread floor: `G = rate * (gross - abs(net))`, with
    `pm.linear_spread_floor_im` default 1 % and
    `pm.linear_spread_floor_mm` default 0.5 %. `gross` is the sum of
    `abs(Qc * M * m)` and `net` the sum of `Qc * M * m` over futures
    and perps. `G` exists because a uniform price move leaves a
    calendar or a future against perp spread almost free of margin. It
    is zero for a single linear position.
- **Rounding.** The sum and the maximum are exact, and the account
  figure is rounded up once to `c_q` (section 2.2 rule 7). The
  breakdown is the worst scenario index and each position's exact term
  in it. One linear position gives exactly the `linear-im/1` figures at
  the default grids; a long option alone gives `im = 0`.
- **Resting orders and admission.** Resting risk-increasing orders
  count as filled, under netting. An order `o` filled at its limit `p`
  loses `l_os = Qc * M * (p - m_s)` for a buy and the negative for a
  sell, with `m_s = m * (1 + x)` exact for a linear order. Admission
  requires
  `collateral - max_fee >= round_up(max(D_adm, max_s(R_s + sum_o max(0, l_os))) + F_adm + G_adm)`,
  over the new order and all resting ones. The scenario term is the
  exact worst case over every combination of fills. `D_adm` is the sum
  over orders of `max(0, d_o)`, the collateral `o` loses when it fills
  at its limit, as ADR 0014 section 6 (amended by XM3-13b) defines it:
  without it a very negative `R_s` absorbs a fill's loss and the fill
  takes the account below its requirement.
  - `F_adm` counts, per option,
    `max(0, -Qc + contracts of resting and new sells)`: the short
    contracts plus the risk-increasing sells.
  - `G_adm` values each linear order at the mark, `abs(Qc * M * m)`, as
    positions are. It uses `gross` plus that notional of every linear
    order, and
    `max(0, abs(net) - that notional of the orders against the sign of net)`.
  - Both use the `im` rates. The two floors are upper bounds, so the
    figure never understates.
  - A failed test is rejected with `InsufficientCollateral`, as above.
  - The risk-reducing exception keeps the per-instrument test above as
    necessary and adds: with `B(P, O)` the admission figure of positions
    `P` and the account's other resting orders `O`, before rounding,
    `d_o + B(P after o, O) <= B(P, O)`. Otherwise the order takes the
    normal test (ADR 0014 section 6, XM3-13b).
- **Manifest.** `margin.rule` (id and version), the grids and the
  floors, with the margin-rs version and checksum (DES-CORE 10.2).
- **Cost.** The view of every account evaluates all scenarios at each
  mark instant.
- **Fallback (D4).** If the margin-rs release with this rule does not
  meet ADR 0013 in time, `margin.rule` names the M2 rule above, the
  view reports the scenario figures as information, and the X-M3 plan
  records the deferral. The liquidation plan then runs with
  `liq.target = Flat`.

Publication (XM8-14): the rule's name and parameters (the M2 rates, or
the scenario grids and floors) are on the wire with the fee schedules
(gateway 13.8.1). A client repeats the gate's admission for an order on
futures, perpetuals and spot from them, to the quantum: the fee, the
margin after the order, the collateral after it and the largest size
admitted. The vectors the venue's gate produces pin the verdict, the
two figures the gate compares (the requirement and what the account has
for it) and the largest size. An account that is not healthy admits only
risk-reducing orders and compares no figures: the client says "Reduce
only". Under the scenario rule a portfolio with options needs the venue's
repricing at its own marks and vols, so the client shows its margin as
computed by the venue; so does a rule the client does not know by name.
A liquidation price is shown, as an estimate, only for an account whose
one margined position is a future or perpetual: there `collateral` moves
linearly with the mark and `mm` is the rate (or the worst `mm` price
move) times the notional. It is not exact: `mm` rounds up, funding moves
the cash and the price is shown rounded.

### 11.3 Not in M2

Liquidation, insurance fund and auto-deleveraging; portfolio margin
(OptionStratLib's `SPANMargin` is single-position with no netting; inventory
issue 11); collateral haircuts for XYZ.

From X-M3 (ADR 0014) the first four are decided: liquidation, the
insurance fund and auto-deleveraging in section 11.4, and portfolio
margin in section 11.2. This section still defers one item: collateral
haircuts for XYZ. XYZ stays at zero collateral for admission and margin
in v1 (D6). A haircut needs a stale-price policy, and nothing in the
X-M3 gate needs it.

### 11.4 Liquidation, insurance draw and auto-deleveraging (X-M3)

ADR 0014 decides this section. DES-CORE 2.2 and 8.3.4 fix where it runs
(sub-step 2.9, after the collateral views of the same `t`) and the
order of its outputs. This section states the money.

The live market (the `serve` presets `seconds`, `short` and
`continuous`, feat/liquidation-impact) runs it with `liq.target`
`MaintenanceBuffer`, `liq.max_slippage` 0.01 (not the default of 0.05),
`liq.option_max_slippage` 0.05, `liq.bankrupt_wait` 30 s,
`liq.max_levels` 10, the
`largest-mm` order, an `INSURANCE` endowment of 1,000,000 USDC posted
at each run's `t_0` and `adl.max_shift` 0.10 (ADR 0014 section 4.2).
The fund is a run's and is not carried; the accounts' balances and
positions are (ADR 0026).

**Due.** An account is due when its 2.8 view has `state != Healthy`,
that is `collateral < mm` or `cash_usdc < 0` or `equity < 0`, and it
has work: an open futures, perp or option position, at least one spot
lot of XYZ, a resting order, or `debt > 0` while `INSURANCE` is
positive. Here and below `INSURANCE` is the free balance (section
10.1).

**Orders.** The account's resting orders are cancelled first, in the
same input, so the liquidation does not race them. Then, per due
account `L`:

- **Spot sale.** XYZ earns no margin credit, so selling it first raises
  collateral and closes no hedge. The core sells the XYZ of `L` in the
  spot book with one IOC order, limit `I_t * (1 - liq.max_slippage)`
  rounded up to a tick, sized to the fewest lots whose proceeds, net of
  the maximum taker fee (section 10.4), reach
  `max(mm - collateral, -cash_usdc)`, or the whole holding in whole
  lots; under `MaintenanceBuffer` `mm` is `1.1 * mm` here. Unfilled XYZ stays held and is offered again at the next pass.
- **Plan.** margin-rs returns reduce-only orders that bring `L` to the
  target `liq.target`: by default the `Default` exit condition
  `cash >= 0` and `collateral >= mm` (section 11.1), the same with a
  cushion of 10 % of `mm` (`MaintenanceBuffer`), or `Flat`. The
  loss budget is `B`, the `INSURANCE` balance at that moment: the plan
  takes no level that would bring its projected equity below `-B`. The
  core sends each order as an IOC limit with no latency. No order
  trades beyond `liq.max_slippage` (default 0.05) from the mark. On an
  option the share is `liq.option_max_slippage` when the run declares it,
  and the allowance is at least 0.1 % of `I_t` and two ticks.
  Partial fills are allowed, and unfilled size stays open.
- Fills, fees and realisations of these orders are ordinary: sections
  10.3 and 10.4, with the maximum taker fee as the plan's bound.

**Residual.** With the ledger after the orders and the marks of `t`,
the shortfall is `X = max(0, -e)`. `e` is the equity of section 10.3
with XYZ at its liquidation value: `I_t * (1 - liq.max_slippage)` per
unit, the worst price the spot sale accepts, and 0 when the balance is
below one spot lot, which cannot be sold. The XYZ term is rounded half
to even to quanta, so `X`, and `Y` below, are integers. `L` is
**bankrupt** when `X > 0`. XYZ is **sellable** when `L` holds at least
one spot lot. The spot book still sells it; this value only decides
the shortfall while it is unsold. In order:

- the view is `Healthy`: outcome `Recovered`;
- `L` has positions and `X > INSURANCE`: the fund is exhausted.
  Auto-deleveraging runs with `Y = X - INSURANCE`, whether or not `L`
  holds XYZ: a spot book that cannot absorb the XYZ never blocks it;
- `L` has no futures, perp or option position and `X > 0`: if it holds
  sellable XYZ, `Open` with no draw: the fund is drawn only once the
  sellable XYZ is gone, so a debtor keeps no XYZ at the fund's expense.
  Otherwise draw `d = min(X, INSURANCE)`: `ClosedCovered` when
  `d == X`, else `Uncovered`;
- otherwise `Open`. This covers `L` with positions and
  `X <= INSURANCE`: nothing is drawn and nobody is deleveraged. The
  plan keeps working the position at later views, with the fund as its
  budget, and the draw comes once `L` is flat.

An `Uncovered` remainder stays in `debt` and in the CCP shortfall
(section 11.2). A flat account whose debt exceeds the fund has nothing
to deleverage: `Uncovered`. A solvent account (`equity >= 0`) below
`mm` that faces an empty book stays `Open`, one outcome per mark
instant, with no escalation: if its equity falls until the shortfall
exceeds the fund, `Y > 0` and auto-deleveraging closes it.

**With `liq.bankrupt_wait`** (the live market; ADR 0014 section 5.1) the
residuals come after the plans of every due account, on one picture of the
shortfalls and of the free fund. If the fund covers them together, an account
with positions whose shortfall has lasted the wait is closed by ADL with
`Y = 0`, at the marks, the fund paying `X`; the time with `X = 0` is not
counted, and erases the count only after a whole wait. If it does not, every
account with `X > 0` is settled at once with its share
`floor(free * X / sum of X)`, the quanta left going one each in account
order, and ADL runs with `Y` the rest of its `X`.

**Auto-deleveraging (ADL).** Without `liq.bankrupt_wait` it runs only when
`Y > 0`, the integer part of the shortfall the whole fund cannot cover.

- **Trigger.** All futures, perp and option positions of `L` are closed
  in the same input, by `InstrumentId`. Spot has no position and is
  never deleveraged; XYZ is sold only by the spot sale. The fund is
  drawn after the closes, and only if `N_all > 0` and `L` holds no
  sellable XYZ: one `InsuranceDraw` of the whole balance, `X - Y`.
  Otherwise nothing is drawn here: while sellable XYZ remains, the
  amount `X - Y` stays in `debt`, is earmarked (section 10.1) and is
  drawn at the pass where the XYZ is gone.
- **Ranking.** The counterparties of instrument `i` are the participant
  accounts with a position of the opposite sign. Accounts with
  `in_liquidation` set are last-resort counterparties: they rank after
  every other account, by the same key and tie-break among themselves.
  Per counterparty `c`, in quanta, from the ledger when the step
  starts: `u = upnl(c, i)` (section 10.3),
  `b = max(abs(basis(c, i)), 1)`, `n = max(notional at mark, 1)`,
  `k = max(collateral(c), 1)` (section 11.1). The profit ratio is
  `u / b` and the leverage `n / k`. Order within each group: accounts
  with `u > 0` first; then the score, descending,
  `(u * n) / (b * k)` when `u > 0` and `(u * k) / (b * n)` otherwise;
  then ascending `AccountId`. Scores are compared by cross
  multiplication with no division. Each of `u`, `n`, `b`, `k` must fit
  a signed 64-bit integer (a larger value halts the run, section 2.2
  rule 5), and each product of four is formed in a signed 256-bit
  integer.
- **Allocation.** Walking the ranking, each counterparty closes
  `min(remaining, abs(Q_c))` lots, so the last one may be closed in
  part. Its resting orders on `i` are cancelled first, with reason
  `AutoDeleverage`, to keep the reservation rule of section 11.2.
  Positions sum to zero per instrument, so the opposite side always
  covers `L` and every position of `L` is closed.
- **Price.** A counterparty is bankrupt when its own `X > 0` as the
  step starts; only an account in liquidation can be. Lots closed
  against a bankrupt counterparty close at the mark `m_i`, with no
  shift, so debt never moves between two bankrupt accounts.
  - `N_all` is the sum, over all lots closed, of
    `abs(Qc_i) * M_i * m_i` at the marks of `t`, each position and
    counterparty rounded half to even to quanta. `N` is the same sum
    over the lots closed against counterparties that are not bankrupt.
  - The shifted lots carry their share: `Y_s = floor(Y * N / N_all)`,
    formed in 256 bits, and
    `Y' = min(Y_s, floor(adl.max_shift * N))`, with `adl.max_shift`
    declared in `[0, 1)`, default 0.10.
  - On the shifted lots the bankruptcy price is
    `p_i = m_i * (N + s_i * Y') / N`, with `s_i = +1` when `L` is long
    and `-1` when short. No price is stored or rounded: only the
    integers `Y`, `Y'`, `N` and `N_all` are. If `N = 0`, `Y' = 0`.
- **Journal.** A close is not a book trade. Each side settles against
  the CCP, cause `Adl` (section 10.2). With `A / D` the exact value of
  the closed `abs(Qc) * M * m_i` in quanta (`D` a power of ten), the
  gross cash of one account on one instrument and one counterparty is
  `A * (N + s_i * Y') / (D * N)` on shifted lots and `A / D` on lots
  closed at the mark, rounded by section 2.2 rule 4. Futures and perps
  pay that cash less the released basis; options pay it in full
  (section 10.3). `L` gains `Y'` in all, up to rounding. The ledger
  sums to zero after the input (section 10.1).
- **Fully allocated.** `Y' = Y`, which needs `N = N_all` and no cap.
  The equity `e` of `L` then equals minus the amount not yet drawn, up
  to rounding. If it is lower, by at most one quantum per position
  closed, one `Adl` entry from the CCP makes up the difference.
  Outcome `ClosedByAdl`, or `Open` while `L` holds sellable XYZ.
- **Not fully allocated.** `Y' < Y`, by the cap or by lots closed at
  the mark: no top-up. The part `Y - Y'`, that is the cap excess and
  the share `Y - Y_s` those lots would have carried, stays in `debt`
  and in the CCP shortfall. Outcome `Uncovered`, or `Open` while `L`
  holds sellable XYZ.
- **No counterparty.** This cannot happen for an open position, since
  accounts in liquidation are counterparties of last resort.
  `N_all = 0` only when every mark of `L` is zero: the closes are then
  at the mark, nothing is drawn and the shortfall stays in `debt`,
  outcome `Uncovered`.
- **Cascade, accepted.** An ADL closes a counterparty up to
  `adl.max_shift` off the mark and removes a position that may have
  been a hedge. It can push that account below `mm`, which makes it due
  at the next view. Agents must handle an `AdlClose` (DES-CORE 8.3.4).

## 12. Price conventions and multipliers

| Quantity | Unit |
|---|---|
| quoted price, strike, index, mark, `A_T` | USDC per 1 XYZ |
| book price | ticks; `price = ticks * tick` |
| order and position size | lots; contracts = `lots * lot` (contracts are lots by default) |
| cash of a fill | `price * contracts * M` USDC `= ticks * lots * k_cash` quanta |
| option payoff | `M * max(A_T - K, 0)` per contract |
| funding payment | `Qc * M * mark_P * rate` USDC |
| Greeks (published) | per 1 XYZ of underlying, before the multiplier; position Greeks multiply by `Qc * M` |

OptionStratLib's `contract_size` and `quantity` are set to 1 in every pricing
call (section 6.9). Xynthex applies `M` and `Qc` itself, so a library default
never leaks into a cash amount.

## 13. Run parameters `r` and `q`

- `r`: USDC rate, continuously compounded, ACT/365F. It is used for
  discounting (`D`, in `Decimal`), for the carry of rule 3 (`b = r - q`),
  and for the funding interest component. It is never passed to a pricing
  kernel: the core kernel (section 6.8) and the OptionStratLib calls
  (section 6.9) are undiscounted, with zero rates. `r` may therefore be
  negative. Default `r = 0.04`.
- `q`: carry yield of the underlying (staking yield or borrow cost),
  continuously compounded. It is used only in Xynthex formulas (rule 3 and
  funding interest), never passed to OptionStratLib, so it may be negative.
  Default `q = 0`.
- Both are constant for the whole run in v1 and are recorded in the
  manifest. A piecewise constant schedule is a later extension.
- These are exchange parameters (ADR 0003). Agents' own `r`, `q` and forward
  are agent parameters (ADR 0004).

## 14. Economic event order within one timestamp

DES-CORE owns the single authoritative table of same-instant classes and
sub-steps (`core-sequencer.md` section 2.2, sub-steps 2.1 to 2.9, agreed with
IMPLEMENTER-01; 2.9 added by ADR 0014). This document keeps no second list and refers to
DES-CORE's numbering. At one instant `t`:

| DES-CORE | Economic content |
|---|---|
| class 0 Control | no economic parameter changes mid-run in v1 |
| class 1 Fundamental | fundamental update at `t` (section 4) |
| class 2.1 | index (section 4) |
| class 2.2 | TWAP fixings, including the fixing at `T` itself (section 7) |
| class 2.3 | marks, by kind (spot, futures, perp, options), then by `instrument_id` within each kind (DES-CORE section 2.2 rule 5; sections 5, 6) |
| class 2.4 | perp premium sample (section 15.1) |
| class 2.5 | funding, if `t` is a funding instant (section 15.3) |
| class 2.6 | expiry `T = t`: halt and cancel resting orders, `A_T`, futures, options, close (section 9, steps 1 to 5), then release of the expired state (section 3.10) |
| class 2.7 | listings, rolls and strike refresh, with their seed marks (sections 3.6, 3.8, 3.9, 5.1; section 9, step 6) |
| class 2.8 | collateral views (section 11) |
| class 2.9 | liquidation, if an account is due at the views of `t`: cancel the resting orders of every due account; then, per due account in `AccountId` order, the spot sale, the margin-rs plan with no latency, the insurance draw and auto-deleveraging (section 11.4; ADR 0014) |
| class 3 Arrival | participant orders, `SessionClose`, GTD eviction |
| class 4 Delivery | to agents, driver only |

Each sub-step processes instruments in `instrument_id` order unless the
table says otherwise. Sub-step 2.9 processes accounts in `AccountId`
order.

**Sampling rule (explicit agreement with DES-CORE).**

- The fundamental update (class 1) runs before sampling (class 2), so a
  sample at `t` sees the fundamental at `t`: `I_t = S_t` (section 4).
- Outside class 3, books change only in two sub-steps: in 2.6, and only
  for instruments of expiry `T`, after their last fixing and their last
  mark; and in 2.9 (ADR 0014), which runs after every sample, mark,
  funding, settlement, listing and view of the same `t`.
- Arrivals carry a total latency of at least 1 ns, so they never land at an
  instant already being dispatched.
- A sample at `t` (sub-steps 2.1 to 2.8) therefore sees books as left by
  every event with time `< t`, the 2.9 inputs of earlier instants among
  them.
- Collateral views (2.8) come after the marks, funding, settlement and
  listings of the same `t`. Liquidation (2.9) comes last and reads only
  those views.
- Within class 2, a later sub-step reads the values an earlier one
  published at the same `t`.

Consequences:

- **Expiry.** No order trades at `T`. Settlement at `T` (2.6) uses all `N`
  fixings, the last taken at `T` (2.2), and comes after the funding at `T`
  (2.5) if `T` is a funding instant.
- **Funding.** A position "open at the funding instant" (ADR 0003) is the
  position after every event with time `< t_f`. Funding at `t_f` uses
  the perp mark at `t_f` (2.3) and the premium samples of
  `(t_f - H, t_f]` (2.4). A liquidation at `t_f` runs after the funding
  of `t_f`.
- **Listings.** An instrument listed at `t` (2.7) gets a seed mark at `t`
  (section 5.1), so collateral views at `t` (2.8) and arrivals from
  `t + 1 ns` see a mark. Its first regular mark comes at the next mark
  instant.
- **Rolls.** The instruments of expiry `T` settle in 2.6 and their
  replacements are listed in 2.7 of the same `T`, so the collateral views
  at `T` (2.8) see the settled cash and the new instruments together.
  Listings create empty books after every sample of `T`, so the sampling
  rule above is unchanged.

## 15. Perpetual funding

### 15.1 Premium sampling

Every `premium_interval` (default 60 s), at the instants
`t_f - H + k * premium_interval` of the funding interval `(t_f - H, t_f]`,
the sequencer takes a premium sample in the sampling step (section 14).
The sample at `t_f` is taken before funding at `t_f` reads the interval:

`P_k = [ max(0, IBP - I_t) - max(0, I_t - IAP) ] / I_t`

with the impact prices of section 5 (default `impact_qty` the same, declared
separately as `funding.impact_qty`). A sample is valid only if both impact
prices exist. The premium index of the interval is the arithmetic mean of
the valid samples, which is time-weighted because the samples are evenly
spaced. With no valid sample, it is 0; the funding record notes this case.

### 15.2 Rate

- Interest component: `i = (r - q) * H / 365 d`, in ACT/365F.
- `rate_raw = Pbar + clamp(i - Pbar, -c_1, +c_1)`, with `c_1` default 0.05 %.
- `rate = clamp(rate_raw, -cap, +cap)`, with `cap` default 0.75 % per
  interval, rounded to 10 decimals.

With a zero premium, the perp funds at the interest rate. This matches the
cost of carry that rule 3 uses for dated futures.

### 15.3 Timing and payment

- Funding instants are `t_f = t_0' + n * H`, on a grid aligned to
  00:00/08:00/16:00 UTC for the default `H` = 8 h, where `t_0'` is the first
  grid instant after `t_0`.
- At `t_f`, each account with perp position `Qc != 0` pays
  `round_half_even(Qc * M * mark_P(t_f) * rate)` to the CCP when the amount is
  positive, and receives it when negative. Longs pay shorts when `rate > 0`.
- Funding is a snapshot. There is no proration by holding time, so a position
  opened just before `t_f` pays a full interval. This is the usual exchange
  convention and a research feature: funding timing games become observable.
- Each funding event records `Pbar`, the number of valid samples, `i`,
  `rate`, `mark_P` and the per-account amounts, and is part of the tape.

**As implemented (QA item 58).** A continuous run (XM9-M4) and the
`serve` presets `seconds` and `short` (`RFullConfig::funding_on_grid`)
take their premium samples and funding instants on the epoch grid above.
B4, R-M3, the library and every run recorded before keep their first
funding `H` after `t_0` (and premium samples from `t_0`), so their
records replay as they ran; the fundamental block version says which
(`docs/design/core-sequencer.md`, R-FULL groups).

The `serve` presets run 20 minute runs, each continuing the simulated
clock of the one before, so a grid instant is usually held by one run,
and two cases differ from a single long run:

- A run's stop comes first at its end instant (class 0), so a run never
  pays a grid instant on its end. The next run starts at the previous
  one's last instant aligned up to the minute, so it starts on that grid
  instant (also after an early stop in the last minute before it), and
  at its own start the funding sub-step would come before the listing and
  the first mark. Such a run pays the grid instant at `t_0 + 1 s`, its
  first mark instant, and the next ones on the grid. Each grid instant is
  therefore paid once: at `t_f` inside the run that holds it, or one
  second into the run that starts on it. A continuous run keeps its rule
  (its first instant strictly after `t_0`). A run whose start is not
  continued from the run before (the first on a fresh volume, a declared
  start, a carry refused, or a start moved past an expiry) may skip one.
- The premium samples are not carried from run to run: the funding of a
  grid instant averages only the valid samples its run took in
  `(t_f - H, t_f]`, at most one a minute since the run's start (at most 20
  for a 20 minute run) rather than the whole interval of 15.1; one paid a
  second into a run has none, so its premium is 0 and its rate is the
  interest's.

## 16. Futures PnL mode for v1

v1 declares continuous mark to market in equity, with cash realised on
reducing fills and final settlement at `A_T`. There is no periodic variation
margin settlement.

- **What it means.** Unrealised PnL is not cash. It enters equity and
  collateral at every mark event (sections 10.3, 11). Cash moves on
  reducing fills (`Realise` entries against the CCP), on fees, on funding
  (perp only) and at expiry (`FuturesSettlement`).
- **Why.** No intermediate settlement price is needed. Reconciliation is
  exact: summed over all accounts, total PnL is
  `sum(sells) - sum(buys) + sum(Q) * m = 0`, because `sum(Q) = 0`.
  Collateral reads equity, so the economic exposure is the same as with
  daily variation margin.
- **Cost.** Cash balances do not show who is losing until positions close.
  Collateral (section 11) must read `upnl`, not cash alone.
- **Alternative (later, switchable).** Periodic settlement at a declared
  daily instant, which converts `upnl` to cash and resets `basis` to the
  mark. It uses the same journal causes.

## 17. Decisions on the open points

COORDINATOR decided P1 to P4 on 2026-11-01. They are recorded here and
folded into the sections cited.

- **P1.** M2 lists one dated future on the expiry of its option chain.
  This MR amends the M2 scope in vision section 7 accordingly: spot, perp,
  one option chain and one dated future on its expiry. The M2 chain's mark forward is therefore rule 1, and the exact
  payoff identity of ADR 0002 is exercised from M2 onwards (sections 3.6,
  6.3). The M2 parity metric is the deviation of book mids from
  `D * (F_A - K)`, plus the strike dispersion of the parity-implied forward,
  which does not depend on `F_A`.
- **P2.** Rule 1 uses the future's smoothed mark, with the basis scaled
  by the open fraction (section 5) and the smoothing declared: half-life, validity test, impact quantity and clamp are run
  parameters recorded in the manifest (sections 5, 6.3). This refines ADR
  0004 rule 1 ("mid of the same-expiry future").
- **P3.** Rule 2 includes the spot `(0, 0)` knot (section 6.3).
- **P4.** Option fees are exchange style by default:
  `trunc_to_quanta(min(bps * I_t * contracts * M / 10_000, cap * premium))`
  in `Decimal`, with defaults 3 bps and 12.5 %, both run parameters
  (section 10.4).

COORDINATOR decided D7 to D9 of the X-M3 plan (`docs/plan/x-m3.md`
section 7) on 2026-11-10. XM3-03 folds them into the sections cited,
with the points the plan left to it.

- **P5 (D7).** The calendar is a run parameter. R-FULL and every claim
  about calendar time use the real calendar; the gate scenario R-M3 runs
  in CI on a compressed one. The compression is one day length, not one
  period per rule, so both calendars give the same rule sequence (section
  3.7).
- **P6 (D8).** 5 futures: two weekly, one monthly, two quarterly dates,
  each rule taking its next dates not already taken, so the count is 5 on
  every start instant and `E_fut ⊆ E_opt` holds (section 3.6). This
  replaces "4 by default, a fifth optional"; 4 is the declared option
  `lifecycle.futures_second_weekly = false`.
- **P7.** A date shared by expiry rules belongs, at every instant, to the
  first rule in the order `D, W, M, Q` that reaches it. A roll moves the
  grid to the cut-off of the settlement instant: one new option expiry per
  settlement, one new future per futures settlement (section 3.8).
- **P8 (D9).** The strike generator and the refresh are Xynthex integer
  code. The grid is fixed per listing, each roll lists a new grid, and
  refresh only adds strikes, at declared instants in sub-step 2.7. The ban
  on Option-Chain-OrderBook's `StrikeGenerator` stays (section 3.9).
- **P9.** Later listings take the next ids in the order future, new
  chain, refresh strikes; marks stay by kind (sections 3.1, 3.8).
- **P10.** The state of an expired instrument is released in its
  settlement input, at the end of sub-step 2.6 (section 3.10).
- **P11.** `W_list`, default 2 s, delays the first counted view of a
  listed instrument in the quote presence criteria (section 3.11).

## 18. Upstream issues

To be filed after consensus. Numbers are local to this document.

**OptionStratLib**

- **U1.** Black-76 IV entry point with explicit forward and discount;
  signed `dividend_yield`. This is a convenience: v1 no longer needs it,
  because the undiscounted zero-rate path of section 6.9 works for any
  `r`. Extends inventory issues 5 and 9.
- **U2.** Cross-architecture deterministic kernels. Route `exp` and `ln`
  in `big_n` (statrs `erf`) and in the IV vega through the `libm` crate, or
  through `Decimal` kernels, with golden tests on `x86_64-unknown-linux-gnu`
  and `aarch64-apple-darwin`. Extends inventory issue 12 with the root
  cause: `f64::exp` and `f64::ln` precision is platform dependent. This is
  the same issue as DES-CORE UP-3 (golden tests) plus UP-5 (`libm`
  backend), which are canonical and are filed once. U2 adds the IV vega
  and the full-iteration scope (section 8.3).
- **U3.** Volatility surface over expiries plus static-arbitrage checks
  (inventory issues 1, 2, 4), for agents and analytics. Not needed for the
  `book` mark volatility source, whose surface and checks are the venue's
  (section 6.6; D10, ADR 0010 as amended by XM3-05).
- **U4.** Arithmetic-average (TWAP) European pricer with a deferred window
  start, discrete samples and fixings (seasoned Asian), extending the
  Turnbull-Wakeman pricer (`pricing/asian.rs:109`). It would replace the
  section 6.5 approximation if reviewers want a closer TWAP mark.
- **U5.** Accept an explicit year fraction in pricing (no
  `ExpirationDate::Days` round trip through `f64`).
- **U6.** Forward from spot and carry, and a perpetual funding model
  (inventory issues 7, 8): optional. Xynthex implements both in its core in
  v1 (sections 6, 15), and could upstream them.

**ExpirationDate** (`expiration_date` crate)

- **U7.** In 0.5.0:
  - `get_years()` and `get_days()` for `DateTime` read `Utc::now()`
    (`src/convert.rs:26,83`).
  - `get_years()` ignores `set_reference_datetime`.
  - `get_days()` on `DateTime` mutates the thread-local reference
    (`convert.rs:81`), which a later `Days` date resolution reads
    (`convert.rs:133`). That is hidden state between calls.

  Proposed: add `get_years_at(now)` and `get_days_at(now)`, and remove the
  mutation, so simulators can use `DateTime` expiries. Until then Xynthex
  passes only `Days` and never calls `get_days()` on `DateTime`.

**Option-Chain-OrderBook**

- **U8.** Configurable symbol expiry instant (today 23:59:59 UTC against a
  lifecycle at 08:00/08:30), and time to expiry from the injected clock
  (extends inventory issue 1, `calculate_tte_years`).

**OrderBook-rs**

- **U9.** Optional instrument metadata (`InstrumentSpec`: kind, `M`,
  expiry) in snapshots, for observability only (inventory issue 9).
- **U10.** Integer impact price: a `MarketImpact` variant that returns
  the exact total cost (`u128`) and filled quantity, not an `f64`
  `avg_price`. `simulate_market_order` already allows this; the issue makes
  it a first-class query.

**New crates**

- **margin-rs.** Implements the section 11 interface as v0.1 in M3:
  liquidation, insurance fund, portfolio margin. ADR 0014 (2026-11-10)
  narrows this scope. The insurance fund, the spot sale and
  auto-deleveraging stay in the core ledger (sections 10.1, 11.4).
  margin-rs supplies pure functions, from a published release:
  - **N-MG1:** a view type with `im`, `mm`, `state`, `debt`, positions
    and reservations at one `seq` (section 11.1);
  - **N-MG2:** a liquidation plan over options and under the scenario
    rule, with the loss budget and a fee per instrument (section 11.4).
    It covers no spot sale, no fund and no loss allocation;
  - **Rule:** the scenario rule of section 11.2, with per-scenario
    values as input.

  `maintenance::assess` is not adopted: the core computes the state.

No issue goes to fauxchange (ADR 0001).
