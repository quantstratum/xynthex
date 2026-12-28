# ADR 0029: value agents

Status: accepted (28 December 2026).

## Context

The live market's takers are noise traders, limit order takers, momentum
and mean reverting takers and arbitrageurs (`docs/design/scenarios.md`,
feat/takers). None of them has an opinion on what XYZ is worth: they read
published prices and books only. The information model of ADR 0006 names
informed traders, and none was built.

The live presets give order flow a transient impact (ADR 0017 section
2.1): a trade moves the index by its term, and that move decays by half
every 600 steps of the fundamental. Between the trade and its decay, the
index is away from the path the process has without the flow. Today only
the decay closes that distance: nobody trades on it.

ABIDES (Byrd, Hybinette and Balch 2019), the usual reference for agent
based markets, takes its price discovery from value agents: each reads
the fundamental with noise, keeps an estimate and trades when the market
is away from it.

## Decision

### 1. What a value agent knows

A value agent observes the **value** of XYZ: the fundamental without the
impact of the order flow, `S_t * exp(-L_t)`, with `L_t` the impact level of
ADR 0017 section 2.1. In a run with no transient impact it is the
fundamental itself. Each observation has:

- a **noise** of its own, multiplicative and normal, with a standard
  deviation in basis points, drawn on the agent's `INFO` stream;
- a **delay**: it reads the value of some steps before.

It keeps an estimate, the exponential average of its observations with a
weight in thousandths. No other agent and no client sees the value: it is
not published on any protocol, and the documents say that it exists.

### 2. How it trades

At the arrivals of a Poisson process of its own it compares its estimate
with the middle of the book it trades, spot or the perpetual. When the
distance is at least its threshold it sends one market order toward the
estimate. The size grows with the distance, from its smallest order at the
threshold to its largest at four times the threshold. It has at most one
order in flight and a position limit. When the price is back within its exit
distance it closes its position. The market order goes through the
collar and the price band as everyone's.

### 3. What it changes in the market

A large order that moves the price now meets traders who know that the
move is not information, so part of it reverts by trading and not only by
decay. Their own orders have impact too, toward the value. Noise and delay
make them wrong at times, which is the adverse selection the makers face.

It does not prove price discovery: the makers quote around the index, which
is published, so the books do not learn the fundamental from this flow (ADR
0006, Consequences).

### 4. Determinism and records

The observation noise is on `Domain::INFO`, keyed by the agent; arrivals
are on its `AGENT` stream. The population is part of the taker profile
and is recorded in a new version of the fundamental block, version 19's
bytes followed by the value agents. A profile without them keeps its
version byte for byte, so every earlier run replays as it ran. Agent ids
start at 4,401.

## Compatibility

No protocol changes. Runs of the `seconds` and `short` presets have other
prices and volumes than before for the same seed.

## Alternatives

- **Observing the index.** It is what every agent sees, so the agent would
  be one more taker of published prices.
- **Observing the fundamental's next step.** A stronger informed trader,
  but its profit comes from the makers with no model of where the
  information is from. It can be added later as another observation.
- **Limit orders at the estimate**, as ABIDES also does. The limit takers
  give the books that flow already; to be measured after this.
