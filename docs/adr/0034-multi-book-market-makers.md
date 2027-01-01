# ADR 0034: market makers of several books

Status: accepted (31 December 2026). Extends ADR 0033 section 3. The actors of the
build in section 7 and the first point of "Not done" are as they were before ADR
0035, which changes the linear makers, the large orders and the arbitrageurs.

## Context

An extra market maker of the roster quoted one kind of book, the options had
only the one maker every run has, and nobody hedged. On a real market one firm
quotes options and futures from one inventory and trades the delta of its
options away in the most liquid book.

## Decision

### 1. One agent made of the makers there are

`DeskMarketMaker` (`crates/xynthex-agents/src/desk_mm.rs`) is one agent with
one account. It has a linear maker for each linear book it quotes and the
options maker, and a hedger. The linear part is unchanged in how it quotes; the
options part follows the mark of each series (section 7). Reports go to the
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
- A run with a desk writes version 22 of the manifest: version 21, with the
  desks after the value agents, and then the own move of each (section 7). A run
  of version 21 replays and re-simulates from its own. Every other run writes
  what it wrote.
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
`mm-options-2`: options only, 5 lots, half spread 40 bps, skew 40 bps, limit 25
lots a series, requote move 5 bps, requote every 5 s at least, hedged in the
nearest future past 2 XYZ with a delta limit of 50 XYZ.

The first version of it, never released, had the mark of a series outside its
best bid and ask for a third or more of the readings of the nearest expiries (QA
N240). There were three causes:

- The quotes were old. A desk requoted all its series when the index moved 5 bps
  or after 5 s, and an option moves by many times the fraction the index does:
  an option of 13.8 with a half spread of 0.055 USDC and a delta of 0.6 is past
  it after 0.09 XYZ, a fifth of those 5 bps. Also, a requote after 5 s ran at the
  first mark of a step, before the other marks of that step had arrived. Now a
  desk requotes a series when its own mark moved by half of its half spread since
  its last quote, and a requote of all waits for the marks of the step. ADR 0035
  (section 5) adds a second reason: its mark is outside its own resting quotes.
- The quotes leaned past the mark. With a skew of five half spreads, two fills of
  a series took both its quotes to one side of it. The skew is now the half
  spread, so at the limit the mark is at the edge. Another desk can lean
  further, if its settings say so.
- The mark is under a tick. A series worth less than 0.01 USDC has no bid below
  it, with the desk or without: 24 %, 10 % and 4 % of the readings of the first,
  second and fourth expiry, the same in a run without the desk. It stays.

The marks step once a second, for everybody at once, and add nothing to it.
Readings with the mark outside the best bid and ask, of the series worth a tick
or more, every 2.1 s in runs of 1,200 s, in the expiry with the most of them
(the nearest):

| seed | before, about | now |
|---|---:|---:|
| 11 | 40 % | 0.39 % |
| 23 | 34 % | 0.12 % |
| 5 | 28 % | 0.15 % |
| 42 | 30 % | 0.23 % |
| 42, 2,100 s, retail on the options | | 1.32 % |

The rule is half, and not less: a quarter cost 462 changed orders a second
against 349, and with either almost no quote that did not lean was past the
mark. There is no floor of a tick: a price that rounds to the same tick sends
nothing, and with one a cheap series would stay a tick off. The makers every run has do not follow their series: they write what
they wrote.

Put call parity does not trade any more, and that is the finding: what it took
was the lean of the quotes past the mark, not their age. With the new requotes
and the old skew the first three still traded 150, 77 and 64 orders with seed
42. With the marks inside the quotes, what a package pays before fees was below
zero in every sample of the five expiries and the four seeds but 0.2 % of those
of one of them, 0.04 USDC per XYZ at most: no threshold makes a trade of it. So
the arbitrageurs keep those they had without the desk: 0.005, 0.05, 0.25 and 1 USDC a package. A
skew of 80 bps gave the first one 15 orders and 0.03 USDC. An edge for them
needs a cause, such as flow that hits one series and not its pair: a retail flow
of 27 orders a second on the options gave the first one 60 orders and 0.15 USDC
in 2,100 s.

Runs of 1,200 simulated seconds, the result at the mark in USDC. "Before" has a
skew of 200 bps, a band of 1 XYZ and the old requotes; the others have the new
ones and a skew of 40 bps, and differ in the band. In brackets, the hedges:

| seed | before | band 1 | band 2 | band 3 | band 5 |
|---|---:|---:|---:|---:|---:|
| 11 | +392 (94) | +394 (104) | +422 (34) | +412 (14) | +424 (9) |
| 23 | +247 (73) | +267 (62) | +286 (16) | +307 (11) | +286 (6) |
| 5 | +75 (20) | +75 (31) | +85 (8) | +94 (5) | +90 (2) |
| 42 | +195 (66) | +229 (62) | +262 (23) | +266 (12) | +248 (3) |
| 42, 2,100 s, retail on the options | | +11,825 (1,697) | +12,411 (1,041) | +11,967 (579) | +12,261 (220) |

The last row has four more retail traders, an order every 150 ms each, of 1 to 8
lots, nearly all on the options. Their hedges cost 307, 263, 221 and 158 USDC
against the mark, 1.3 to 2.6 % of the result. A band of 2 is better than 1 in all
five, with a quarter to three fifths of the hedges. Past 2 the result is not
clearly better and the delta it carries does grow with the band: so 2.

The median spread of an option above 5 USDC was 0.81 % of its mark in all four,
and 4.01 % without the desk. The options maker every run has earns less, as the
desk takes its flow: with seed 42, 17 USDC against 787. The same happens among
desks: nearly all the flow goes to the one with the least half spread (the
tester saw 3,167 fills in one of eight, and 18 to 108 in the others).

Only the hosted presets `seconds` and `short` have it
(`RFullConfig::hosted_market`), and not with `scenario.bots.takers`, which puts
plain noise traders in place of the whole population. The execution environment (ADR 0030) keeps the
market its agents were trained on. A deployment with a stored roster keeps its
own until "Factory settings", whose dialog names the actors that come, go or
change. A run of the factory roster now writes version 22 of the manifest, and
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
| options of a desk | 2 x 640 series over its requote interval, and 1.3 over its half spread; 1,280 at most |
| retail, value, momentum, mean reversion | 5 over its mean gap or cooldown |
| limit orders | 10 over the mean gap: the order and its cancel |
| arbitrageurs | 5 a leg and a scan, within the packages of a run |

The second term of the options of a desk is for the series that follow their own
marks, more the tighter the quotes. It is from above: a desk changed 723, 612,
363, 255 and 105 orders a second with a half spread of 5, 10, 40, 100 and 150
bps, the last with a requote every 60 s, and the estimate is 1,280, 1,280, 581,
386 and 108.

The estimate is of the mean over a run, not of its peak. Runs of the factory
roster, at 4,187 by it, had a mean of 1,787 to 1,868 orders a second, and single
seconds reached 4,785.

An order of a taker counts five: the market makers put back what it took, and
by what a run writes it weighs about as much as five quotes. The roster answer
has the limit and the estimate, and the panel refuses in the form with the same
words. A stored roster over the limit does not stop the venue: the run starts
with the factory actors and the panel says why.

Runs of 1,200 simulated seconds at the highest speed, on a shared Linux host of
16 cores:

| roster | estimate | run, wall | against the clock | run, peak | verifier, peak | verifier, wall | folder |
|---|---:|---:|---:|---:|---:|---:|---:|
| factory, seed 42 | 4,187 | 295 s | 4.1x | 486 MB | 443 MB | 132 s | 671 MB |
| factory, seed 11, a livelier run | 4,187 | 250 s | 4.8x | 537 MB | 493 MB | 131 s | 774 MB |
| factory before the series followed their marks, seed 42 | 3,862 | 264 s | 4.5x | 460 MB | 417 MB | 158 s | 625 MB |
| factory without its desk | 3,606 | 549 s | 2.2x | 393 MB | 355 MB | 168 s | 545 MB |
| the same and 8 desks of 5 levels | 6,214 | 541 s | 2.2x | 883 MB | 807 MB | 268 s | 1,122 MB |
| retail at 780 a second, at the limit | 7,263 | 496 s | 2.4x | 715 MB | 677 MB | 302 s | 1,296 MB |
| the same and 8 desks of 14 levels, at the limit | 7,222 | 917 s | 1.3x | 1,056 MB | 1,018 MB | 718 s | 1,461 MB |
| retail at 1,000 a second | 8,363 | 725 s | 1.7x | 810 MB | 769 MB | 176 s | 1,504 MB |
| retail at 2,000 a second | 13,363 | 460 s | 2.6x | 1,248 MB | 1,211 MB | 208 s | 2,496 MB |

The folder is what binds: the target was 1.5 GB a run and 2 GB for the
verifier. The factory roster is at 4,187, so the limit is 1.7 times its rate:
twice would be 8,374, over what the folder allows. The rows with eight desks are
from before the series followed their marks. The memory of
the verifier grows with the run because it decodes every input of the run into
one list before it replays; the live run holds its tape until it closes.

The host was shared, so the wall times vary; sizes and memory do not.

### 9. Up to 250 levels a side

A maker of one book took at most 128 levels a side, and one of several books 20.
Both take 250 now. The bound of one actor does not protect a run: the total of
section 8, the 5% price band and the inventory limit do, and none of them
changed. At the nominal price a ladder of 250 levels stays inside the band with
a step of 19 ticks when its half spread and its skew add up to 26 bps at most. A
ladder that breaks one of the three is refused with the cause and what to lower.

Measured near the limit of orders: 1,200 simulated seconds at the highest speed,
seed 42, on a shared Linux host of 16 cores, two runs at a time.

| roster | estimate | run, wall | against the clock | run, peak | verifier, peak | verifier, wall | folder |
|---|---:|---:|---:|---:|---:|---:|---:|
| factory | 4,187 | 114 s | 10.5x | 492 MB | 457 MB | 70 s | 682 MB |
| and 4 desks of spot and perpetual and 11 makers, of 100 levels | 7,247 | 194 s | 6.2x | 997 MB | 950 MB | 117 s | 1,452 MB |
| and 4 desks and 3 makers, of 150 levels | 7,287 | 195 s | 6.2x | 1,056 MB | 1,006 MB | 119 s | 1,535 MB |
| and 3 desks and 2 makers, of 200 levels | 7,187 | 202 s | 5.9x | 1,040 MB | 992 MB | 123 s | 1,509 MB |
| and 3 desks, of 250 levels | 7,187 | 197 s | 6.1x | 1,013 MB | 965 MB | 125 s | 1,460 MB |

**What a run costs is set by its orders, not by how deep each ladder is**: 100 and
250 levels take the same time, memory and folder. At the pace of the clock the
public time fell behind by 361 ms at most with 250 levels, 358 with 100 and 326
with the factory roster (80 simulated seconds each). At three times the clock,
which is a core three times slower, 250 levels fell behind by 350 ms at most. So
the bound is 250 and the total of section 8 is what protects the run.

It was not so before the venue kept what the other orders of an account add up
to (ADR 0018): it read them all again at each new order, and two rosters of 250
levels at the limit ran at 0.7 and 0.8 times the clock on another host, where the
factory roster ran at 3.6.

A level that would take the net delta of a maker of several books past its limit
is not quoted: 250 levels of 1 XYZ need a delta limit of 250 XYZ, and with 100
it rests 100 a side. The form says so beside the limit.

## Consequences

- The options can have more than one maker and a tighter spread.
- One desk at every bound (250 levels on the seven linear books, options every
  second) passes the limit of orders: the total refuses it, not its own bounds.
- The estimate exists twice, in the service and in the form. Both tests have
  the same numbers.

## Not done

- Of the arbitrageurs of relations only the first trades, 12 to 40 orders a run,
  as before the desk: it lost 2.2, 5.1 and 5.7 USDC in three of the four seeds
  and made 3.3 in the other. With a lower threshold more of them trade, and lose: perp basis and calendar at 0.12 USDC a package made +0.45,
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
