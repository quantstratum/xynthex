# ADR 0028: hedge mode, a long and a short in one instrument

Status: accepted (user decision of 2026-12-27: net margin; issue #35).

## Context

- The ledger keeps one signed `Position` per account and instrument
  (`crates/xynthex-core/src/ledger/mod.rs`). Margin, admission,
  liquidation, ADL, funding, settlement and the carry between runs all
  read it.
- A user wants to hold a long and a short in the same instrument, mainly
  to run two strategies on one account without one closing the other.
- A matched pair has no exposure: whatever the mark does, what one side
  gains the other loses, and its funding cancels out.
- Runs without the feature must keep their bytes (ADR 0023).

## Decision

### 1. The net position stays; the sides are kept beside it

Issue #35 proposed two ledger positions per instrument. Instead the net
`Position` stays as it is, and a hedged account also keeps two **legs**
per derivative, `long` (never negative) and `short` (never positive),
each with its size, basis, realised amount, fees and funding. After every input:

- `long.q + short.q = net.q`, the short leg signed;
- realised less basis, fees and funding of the two legs move by exactly
  what those of the net position move, so PnL, fees and funding add up to
  the quantum. The count starts when the mode is set, or at the start of a
  run that carries the legs: what the net position realised before is not
  in them.

The net position alone moves cash and sets margin. The legs only say how
the result is shared between the sides. So the zero sum, both margin
rules, the liquidation plan and ADL keep their code.

Two ledger positions were rejected: every consumer of the position above
would change, and each margin rule would have to net them again to give
the right figure.

**What a user may notice.** Opening a short of 1 at 110 over a long of 1
from 100 books 10 of cash at once, because the net position closed. The
legs show 0 realised and 10 unrealised on the long. Equity and available
collateral are the same either way; only the cash balance differs from
the sum of the realised amounts of the legs.

### 2. The mode

Per account: `oneWay` (default) or `hedge`. It is changed by a taped
input and refused while the account has an open derivative position, or a
live order or an open trigger on a derivative, with a reason for each. The
spot balance, and orders and triggers on the spot book, do not count: they
name no leg in either mode. It is kept between runs. It
applies to perpetuals, futures and options; spot has no legs. Agents and
RL accounts stay one way.

### 3. Orders

In hedge mode an order on a derivative names its side, `positionSide`
`long` or `short`:

| Order | `long` | `short` |
|---|---|---|
| buy | opens or adds | closes |
| sell | closes | opens or adds |

- A missing `positionSide` in hedge mode is refused, and so is one in
  one way mode or on spot.
- **A closing order never flips its leg.** It follows the reduce only
  rules of ADR 0023 against the leg. One that rests is refused when it is
  larger than the leg less the other resting closes; one that executes at
  once (market, IOC, FOK) only when it is larger than the leg, so a stop
  is not refused because a take profit rests. A trigger's child that
  rests is bounded in the same way, and the older closes it leaves
  uncovered are cancelled. Resting closes are trimmed to what is left
  after the order, after each trigger child and after each liquidation,
  so a later fill of the same input never opens the other leg.
  `reduceOnly` is accepted on a closing order, where it changes nothing,
  and refused on an opening one.
- Post only, IOC and FOK do not change.
- Self-trade prevention does not change: a short that would trade with
  the account's own resting buy is refused, as today.
- A trigger names its leg too. A take profit or stop loss is clipped to
  that leg and is cancelled when that leg is closed.

`positionSide` takes two bits of `OrderFlags`, which the tape (tag 22)
and the checkpoint already write only when they are set.

### 4. Margin

Margin is on the **net** position, as today: a matched pair needs none.
Two consequences to document:

- Closing one leg of a pair raises the net exposure, so it needs margin
  and can be refused for lack of collateral. An account restricted to
  reducing its risk may close only the larger leg.
- The liquidation price belongs to the net position. Both legs show the
  same one, and a matched pair has none.

The alternative is gross margin, where each leg pays as if it were alone.
It would charge for a risk that does not exist, and it would need a
second margin path in both rules.

### 5. Liquidation, ADL, funding and settlement

- Liquidation and ADL close net exposure. The fill goes to the leg on the
  side of the net position, which is always at least as large as the net,
  so it never goes below zero. The smaller leg is not touched.
- Funding and settlement move the net amount. The long leg's part is
  computed and rounded; the short leg takes the rest, so they add up.
- An expiry is told by leg: a row per open leg with the leg's own result,
  a matched pair's included. The rows add up to what the legs earned, not
  to the cash moved at the expiry (section 1).
- A fill's fee goes to the leg its order names.

### 6. Carry between runs

The carry between runs records the legs with their basis, next to the net
position, in version 4 of the manifest's carry block, written only when a
declared account is in hedge mode. A leg whose instrument expired
between runs goes with its net position, whose settlement is all the cash
that was owed. The mode is carried too, with or without positions.

The previous run's realised total is the legs', plus what the net
positions realised before the mode was set. Those of a net position would
count the profit of a pair opened in one run and closed in the next twice.
For a leg pair the next run does not list, the difference (the net basis
less the two legs') is added, since no later run counts it.

### 7. Protocols

| | Order | Position |
|---|---|---|
| WS, REST | `positionSide` | one row per leg, id `<instrument>:long` or `:short` (already reserved by ADR 0024) |
| FIX | `PositionEffect (77)`: `O` opens, `C` closes; with the side it gives the leg | none, as today |
| SBE | two bits of `execInst` (`positionSide` on a trigger), schema version 5 | none, as today |
| Account API | read and set the mode | |

An existing client on a one way account sees no change, but for a FIX
client that sends `77`: it was ignored, and it is refused now, since a
client that names a leg takes the account for a hedged one. One that reads a
hedged account gets two rows for an instrument where it had one.

**Web.** The mode is a setting in Account. In hedge mode the ticket shows
Open and Close beside Buy and Sell, and Positions has a row per leg with
its own Close, TP and SL.

## Delivery

1. Core: legs, mode, orders, triggers, carry, replay and checkpoint.
   Nothing visible outside. Full gate.
2. WS, REST, OpenAPI, the account API, the web and the user guide.
   The server half (WS, REST, OpenAPI, the mode) is in; its wire is
   gateway.md 13.8.4 and 13.8.5. The web is still to do.
3. FIX and SBE, then the five client libraries. The server half is in;
   its wire is gateway.md 12.4, 12.6, 13.5, 13.6.3 and 13.6.4. An order
   of theirs that names no leg on a derivative of a hedged account is
   refused `Unsupported`, so a client from before the legs reads what it
   did; one that names a leg the mode refuses is `PositionSide`. The
   client libraries are still to do.

Each step can be released alone. The mode cannot be set until step 2.

## Tests

- Properties: random fills, funding, settlement, liquidation and ADL keep
  the two identities of section 1, and no leg goes below zero.
- The same orders on a one way and a hedged account give the same equity,
  margin and liquidation, as long as no order needs the closing rule.
- A matched pair keeps its equity, before fees, through a 50 % move.
- Existing goldens and fingerprints do not move. A run with hedged
  accounts replays to its own fingerprint, also from a checkpoint and
  into the next run.

## Resolved during step 1

- The leg of a fill comes from the flags of its order, so replay derives
  it: the output carries it in memory and its stable encoding does not
  change.
- One way accounts pay no latency: 144,953 orders of the `seconds` preset
  (seed 7, 120 s, release build, Mac mini M4, 2026-12-27) take a median of
  9.6 us and a p99 of 38 us each with and without the change.
