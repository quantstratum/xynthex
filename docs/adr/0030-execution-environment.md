# ADR 0030: the execution environment

Status: accepted (28 December 2026).

## Context

The RL environments of ADR 0016 train a quoting agent: `Lockstep` quotes a
future with a perpetual hedge, `Options` quotes option series. The other
usual task of market simulators is execution: buy or sell a large quantity
inside a window for the best price, as in the execution environment of
ABIDES-Gym (Amrouni et al. 2021). Xynthex had no environment for it.

## Decision

### 1. The task

One controlled agent works a **parent order**: a side and a number of lots of
one linear instrument, a dated future or the perpetual, inside a window of
`max_steps` decisions, one a second by default. It is a third mapping of the
common core of ADR 0016 (`xynthex_rl::execution_env`), so its episodes are
sealed, replay and carry a policy hash as the others do. Its host id is
`xynthex/Execution1-v1`.

### 2. The market

The episodes run on the live market (`RFullConfig::live_market`), the one the
`serve` presets `seconds` and `short` ran until ADR 0034 added a market maker on
the options to them and not to the episodes: its makers, its takers, the value
agents of ADR 0029 and the transient impact of ADR 0017. The rule that
refused a taker population beside controlled agents is lifted: both were
already recorded in blocks of their own, so no block version moves and no
recorded run changes.

The impact is what makes the task. A first version kept R-FULL's noise
traders and an impact that does not decay. There, sending 2,000 lots at once
cost 26 to 28 basis points, and working them evenly over 60 seconds cost 29
to 39: every child moved the price for good, and the first order was the only
one that did not pay for it. With an impact that halves every minute, slower
trading pays less.

### 3. Action

`MultiDiscrete [kind, size, offset]`:

- **kind**: hold; a market order; a limit order; cancel every working order.
- **size**: the child's share of the parent, 1, 2.5, 5, 10, 25 or 100 %.
- **offset**: a limit's distance behind the best price of its own side, 0, 5
  or 20 ticks.

A child is cut to the lots that are neither executed nor working, counting an
order as working until the venue reports its end. So no sequence of actions
executes more than the parent, whatever is in flight. At most eight orders
work at once. A child that cannot be sent is skipped and reported in the step
info. No row of the space is refused.

### 4. Observation

Fourteen values in `[-1, 1]`, from the agent's own reports and its feed: the
share executed, the share of the window gone and their difference, the share
working, the book imbalance over every level and over five, the spread, what
is left against the depth it would take, the move of the mid since the
arrival, the average price paid against the arrival mid, the side, and the
mid's last three moves. A move against the order is positive on both sides,
so one policy can serve both.

### 5. Reward

The result of the parent order at `b` is the sum over its fills of the
distance from the **arrival price** in its favour times the quantity, less
fees. The arrival price is the instrument's last published mark at or before
the first decision: unlike the mid, it is in the tape. When the window ends,
or the account defaults, each lot left costs 100 basis points of the arrival
price. A step's reward is the change of that result, exact in USDC; the
trainer receives it in basis points of the parent's value. Its sum is minus
the implementation shortfall.

It is a pure function of the outputs, so a test recomputes every reward from
the replayed tape. The lockstep tape of R-FULL now keeps, for the reward, the
fills of the controlled accounts and the marks of the linear instruments; what
is written to disk does not change.

### 6. End

The episode is `Terminated` when the parent is executed, or on `Default`, and
`Truncated` at the end of the window.

### 7. What it does not do

- One agent. Two agents working orders on one book would end each other's
  episode under the core's rule that one end ends all.
- The side and the size are fixed for a pool. To train over several, build
  one pool for each.
- The agent sees aggregated levels and not its place in the queue.

## Consequences

Measured on three seeds, buying 2,000 lots of the perpetual, in basis points
of the parent (negative is a cost):

| Policy | Seed 0 | Seed 1 | Seed 2 |
|---|---|---|---|
| All at once at market | -27.3 | -27.2 | -28.5 |
| 1 % at market when behind an even schedule of 300 s | -32.5 | -15.4 | -5.6 |
| Resting at the best bid, taking what falls behind | 0.6 | 5.6 | 16.3 |

Three seeds show the ordering and not its size: over 300 seconds the
market's own moves are of the same order as the costs. The release test
`working_a_large_order_costs_less_than_a_sweep` keeps the first two rows'
order over the total.

An episode costs more to run than those of the library rows: the live market
has every maker, taker and option series.
