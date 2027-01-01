# ADR 0034: market makers of several books

Status: accepted (31 December 2026). Extends ADR 0033 section 3.

## Context

An extra market maker of the roster quoted one kind of book, the options had
only the one maker every run has, and nobody hedged. On a real market one firm
quotes options and futures from one inventory and trades the delta of its
options away in the most liquid book.

## Decision

### 1. One agent made of the makers there are

`DeskMarketMaker` (`crates/xynthex-agents/src/desk_mm.rs`) is one agent with
one account. It has a linear maker for each linear book it quotes and the
options maker, unchanged in how they quote, and a hedger. Reports go to the
part that owns the instrument, a hedge is known by its client order id, and an
automatic deleveraging reaches the part of its instrument.

### 2. One inventory

- The net delta is in XYZ: lots times the XYZ of a lot times the delta of the
  instrument, one on a linear book. The XYZ the account starts with are not in
  it.
- The host computes the deltas of the options with their marks, by the same
  deterministic functions, rounded to six decimals, and sends them as an event.
- The linear books lean by the net delta over the delta limit and by nothing
  else: a long spot hedged with a short future is no reason to quote lower. An
  option leans by its own position over its limit, plus the shared delta times
  its own delta. The lean moves in steps of a fiftieth, or each small fill
  would replace every order of every book.
- A level that would take the absolute net delta past the limit, and further
  than it is, is not quoted. Each book counts its own levels, so several books
  filled at once can pass the limit; the hedge brings it back.
- The inventory limit of each book and of each series stays.

### 3. The hedge

Past the band, one immediate or cancel order in the hedge book (spot, the
perpetual or the nearest future whose settlement window is not open) for the
nearest whole lots, half a lot toward fewer, at most 0.5% from the mark. One at
a time, and at least a gap between two. It never leaves the absolute delta
larger. The venue cancels an order that meets a quote of its own account, so
the desk first takes that side of its quotes away, waits until none of it
rests, and quotes it again after the answer. A desk can have no hedge; its band
and gap are not read then.

### 4. Two desks must not trade in circles

Measured: two desks whose quotes lean further than their half spread traded all
640 series with each other and back, at every mark. The absolute delta reached 150
XYZ with a limit of 50, the run had about 3,000 fills a second, and one desk
lost 800,000 USDC in ten simulated minutes. Three rules end that:

- the shared delta moves an option by half of its half spread at most, so the
  delta alone cannot cross two desks;
- a fill of one level on each linear book, or of one quote of a series, may not
  move the quotes by more than the half spread:
  `skew x size <= half spread x limit`. Other settings are refused, with words;
- the half spread of a book is still of one maker only (ADR 0033), now with the
  options and the desks counted.

The same case with the first rule has no rejected order and no loop. The makers of one
book (ADR 0033) have no such rule and keep their settings.

These rules bound the skew, not the hedge (QA P64). When an outside account
bought 160 XYZ of the nearest future, the makers that do not hedge leaned away
and the best quote was of another desk: each hedge gave its position to a desk,
which hedged and gave it back, once a second for as long as it was watched. So
there is a fourth rule: for 60 s after a hedge, every linear book of the desk
quotes the side that would give the position back further from the mark, by as
much as the hedge traded past it. Two desks then pay more at each turn, until a
maker that does not hedge is cheaper and the position leaves them.

The factory roster, that purchase (8 orders of 20 XYZ in 4 s), half spreads of
3.5 bps and up, band 2 XYZ, gap 1 s, 90 s from the purchase. "Before" is the
tester's measurement of a run each, "after" is one run each with another seed:

| desks | hedges a desk, before | after | longest over the band, before | after |
|---|---:|---:|---:|---:|
| 2 of futures, hedged there | 44 | 3 | 50 s | 0 s |
| 4 | 24 to 35 | 3 | 40 s | 0 s |
| 8 before, 7 and the options desk after | 29 to 50 | 2 or 3 | 51 s | 0 s |
| 2 of spot and of futures, each hedged in the other | 16 and 18 | 3 and 6 | 16 s | 4 s |
| 4 of them | 17 to 21 | 2 to 7 | 16 s | 4 s |

The crossed futures desk lost about 485 USDC in its hedges in spot before, and
7.6 after, with 12.6 earned by its quotes: the loss was the circle, not the book
or the gap. Both sides of the hedged books stay quoted all the time.

Tried first and left: not to quote that side at all for 2, 5 or 10 s. The circle
ends, but the desks were on one side four fifths of the time, and each time the
side came back the makers still away from the mark took all of it and the desks
hedged again. With the price it came back after 10 s and 30 s too; at 60 s once,
with 3 or 4 orders. The time is a constant, not a setting.

### 5. In a run

- Ids 11,001 to 11,008, at most 8 active and 16 in the roster. The account has
  the cash of every agent and twice the notional of all its limits.
- A run with a desk writes version 21 of the manifest, with the desks after
  the value agents. Every other run writes what it wrote.
- When a desk quotes options, the options makers requote in two passes: those
  that step away first, so none trades with another's old quote.
- Desks need the market of the hosted venue (its profile, takers, bounded
  impact and rolls); a configuration without them is refused.

### 6. The roster and the panel

The type is `desk`: the books, one quoting for the linear books in XYZ (their
lots differ), one for the options in lots, and the hedge. The panel lists it as
"Market maker" with its books, as any other: `desk` is an internal name (QA
N235). A new market maker finds "Options" and "Several books" in its list of
books, and a desk of options only is valid.

The panel shows the net delta of every account, not the sum of its lots, which
took a call and a put as the same risk (QA N234). An option counts by its delta
at its last mark, by the function the desks use. For a desk the figure is the
agent's own, with the spot it traded in the run, beside its limit, its band and
the hedges it sent. The host works out a delta once a simulated second, and
only of the series somebody holds. The run reads none of it.

### 7. The factory roster has one

The options had one maker, with a spread of 4 % of the mark, and no
arbitrageur of put call parity ever traded. The roster of the build now has
`mm-options-2`: options only, 5 lots, half spread 40 bps, skew 200 bps, limit 25
lots a series, requote move 5 bps, requote every 5 s at least, hedged in the
nearest future past 1 XYZ with a delta limit of 50 XYZ. The first three parity
arbitrageurs, on the first, third and fourth expiry, ask for 0.005, 0.02 and 0.1
USDC a package. The fourth, on the fifth expiry, keeps 1 and does not trade:
with less it traded with refused legs and lost in one of three seeds.

Runs of 1,200 simulated seconds: the result at the mark in USDC, and the orders
(three a package) of each arbitrageur:

| seed | desk | parity 1 | parity 2 | parity 3 |
|---|---:|---:|---:|---:|
| 11 | +392 | +0.49, 150 | +1.52, 90 | +2.68, 60 |
| 23 | +247 | +0.49, 150 | +1.42, 89 | +2.04, 61 |
| 5 | +75 | -0.01, 20 | -0.05, 70 | +0.11, 3 |
| 42 | +195 | +0.58, 150 | +0.99, 90 | +1.30, 61 |

The median spread of an option above 5 USDC was 0.81 % of its mark in all four,
and 4.01 % without the desk. The options maker every run has earns less, as the
desk takes its flow: with seed 42, 18 USDC against 787. The same happens among
desks: nearly all the flow goes to the one with the least half spread (the
tester saw 3,167 fills in one of eight, and 18 to 108 in the others).

In three of the four seeds the arbitrageurs used all the packages of a run, 50,
30 and 20, in the first 500 to 1,100 s, and in the quiet one they did not. The
first one spreads its trades over the whole run if it looks every 10 s and not
every 20 ms, but earns less: +0.26 with seed 42 and -0.04 with seed 5. At 0.05
USDC it made +1.64 with 42 and did not trade with 5. It keeps its looks, being
the fastest of the market, and its threshold.

Only the hosted presets `seconds` and `short` have it
(`RFullConfig::hosted_market`), and not with `scenario.bots.takers`, which puts
plain noise traders in place of the whole population. The execution environment (ADR 0030) keeps the
market its agents were trained on. A deployment with a stored roster keeps its
own until "Factory settings", whose dialog names the actors that come, go or
change. A run of the factory roster now writes version 21 of the manifest, and
a run from before replays from its own. The identity of the scenario is the
same, so the first run continues the clock, the index and the accounts.

### 8. A limit on the orders of all the actors

A roster could be valid and too heavy: 200 retail traders at their least gap
made a run of 5.4 GB whose verifier took 4.2 GB. The service now adds up the
orders a second of all the active actors, those every run has included, and
refuses a total over 7,300. It is an estimate from above:

| actor | orders a second |
|---|---|
| market maker | 2 x levels x books, as the price moves once a second |
| options of a desk | 2 x 640 series over its requote interval |
| retail, value, momentum, mean reversion | 5 over its mean gap or cooldown |
| limit orders | 10 over the mean gap: the order and its cancel |
| arbitrageurs | 5 a leg and a scan, within the packages of a run |

An order of a taker counts five: the market makers put back what it took, and
by what a run writes it weighs about as much as five quotes. The roster answer
has the limit and the estimate, and the panel refuses in the form with the same
words. A stored roster over the limit does not stop the venue: the run starts
with the factory actors and the panel says why.

Runs of 1,200 simulated seconds at the highest speed, on a shared Linux host of
16 cores:

| roster | estimate | run, wall | against the clock | run, peak | verifier, peak | verifier, wall | folder |
|---|---:|---:|---:|---:|---:|---:|---:|
| factory, seed 42 | 3,862 | 264 s | 4.5x | 460 MB | 417 MB | 158 s | 625 MB |
| factory without its desk | 3,606 | 549 s | 2.2x | 393 MB | 355 MB | 168 s | 545 MB |
| the same and 8 desks of 5 levels | 6,214 | 541 s | 2.2x | 883 MB | 807 MB | 268 s | 1,122 MB |
| retail at 780 a second, at the limit | 7,263 | 496 s | 2.4x | 715 MB | 677 MB | 302 s | 1,296 MB |
| the same and 8 desks of 14 levels, at the limit | 7,222 | 917 s | 1.3x | 1,056 MB | 1,018 MB | 718 s | 1,461 MB |
| retail at 1,000 a second | 8,363 | 725 s | 1.7x | 810 MB | 769 MB | 176 s | 1,504 MB |
| retail at 2,000 a second | 13,363 | 460 s | 2.6x | 1,248 MB | 1,211 MB | 208 s | 2,496 MB |

The folder is what binds: the target was 1.5 GB a run and 2 GB for the
verifier. The factory roster is at 3,862, so the limit is 1.9 times its rate:
twice would be 7,724, over what the folder allows. The memory of
the verifier grows with the run because it decodes every input of the run into
one list before it replays; the live run holds its tape until it closes.

The host was shared, so the wall times vary; sizes and memory do not.

## Consequences

- The options can have more than one maker and a tighter spread, and an
  arbitrageur of put call parity then finds trades.
- Eight desks at every bound (20 levels, options every second) pass the limit
  of orders: the bounds of one desk stay, and the total refuses it.
- The estimate exists twice, in the service and in the form. Both tests have
  the same numbers.

## Not done

- Of the arbitrageurs of relations only the first trades, 30 or 40 orders a run,
  as before the desk: it lost 4.0, 4.6 and 6.0 USDC in three of the four seeds
  and made 0.30 in the other. With a lower threshold more of them trade, and lose: perp basis and calendar at 0.12 USDC a package made +0.45,
  -2.15 and -5.47 in three seeds, at 0.05 +2.23 and -4.79 in two, and the others
  lost or did not trade. Every maker of a linear book quotes around its own
  mark, so cash and carry was at most 0.39 USDC per XYZ apart before fees, and
  about 1 bp a leg takes more than that. An edge needs a cause: makers that
  lean by the position of their own book for longer, flow that hits one book
  and not the others, or lower fees for them. None of the three is measured.
- A desk does not hedge gamma or vega, only delta.
- A desk quotes every series and every future, not some of them.
- Changes during a run (ADR 0033 section 4) do not exist for any actor yet.
- The verifier still reads the whole run into memory.
