# ADR 0035: a market in which every actor trades

Status: accepted (1 January 2027). Changes the actors of the build set by ADR
0033 and ADR 0034 section 7. The rules of both stay.

## Context

In a run of 20 minutes of the hosted market most market makers had no fill,
and of the arbitrageurs only the first of the perpetual basis traded, and it
lost in three of four seeds. With seeds 11, 23, 5 and 42, 60 of the 124 pairs of
a linear maker and a run had fewer than 20 fills, and in 28 one maker had more
than 60 % of the fills of its book.

The causes, each measured:

- **The price decides and nothing else does.** The makers of a book had half
  spreads from 0.5 to 20 basis points. An order takes the best price, so all
  the flow went to the closest one. More levels, or larger ones, change nothing
  behind a maker that is never used up.
- **No order was large enough to use it up.** The largest market order was 500
  lots: on spot, half an XYZ.
- **Every book was right.** Each maker quotes around the mark of its book, and
  the mark of a future follows the middle of its own book. A book that moved
  took its mark with it, so its makers saw no reason to bring it back, and the
  distance between books was too small to pay the fees of closing it.
- **The fees were larger than the gap.** An arbitrageur paid 1 basis point a
  leg.

## Decision

### 1. Makers near one another

`MarketProfile::ACTIVE` keeps the books, the sizes and the base makers of
`LAYERED`, and has other extra makers. Their half spreads are within 0.6 basis
points of each other. What differs is what a firm chooses: how much it shows,
how deep, how far it leans, how much it can hold, and how soon it comes back.

| book | levels x step | first size, growth | half spread, bps | skew, bps | limit, lots | past it, lots | requote, bps | refill |
|---|---|---|---:|---:|---:|---:|---:|---:|
| spot | 3 x 6 | 40, 0 | 0.5 | 6 | 600 | 0 | 0 | 5 ms |
| | 7 x 12 | 300, 75 | 0.6 | 20 | 15,000 | 0 | 0.25 | 25 ms |
| | 12 x 80 | 700, 950 | 0.7 | 60 | 60,000 | 100,000 | 0.3 | 100 ms |
| each future | 3 x 6 | 10, 0 | 0.7 | 8 | 200 | 0 | 0.3 | 10 ms |
| | 8 x 15 | 120, 45 | 0.75 | 24 | 6,000 | 100,000 | 0.35 | 40 ms |
| | 10 x 80 | 300, 1000 | 0.9 | 45 | 15,000 | 900,000 | 0.4 | 150 ms |
| perpetual | 3 x 6 | 1, 0 | 0.5 | 6 | 60 | 0 | 0 | 5 ms |
| | 8 x 6 | 4, 0 | 0.6 | 12 | 1,500 | 0 | 0 | 10 ms |
| | 10 x 10 | 6, 4 | 0.7 | 30 | 6,000 | 200,000 | 0.3 | 20 ms |
| | 9 x 23 | 16, 4 | 0.8 | 50 | 10,000 | 100,000 | 0.35 | 50 ms |
| | 10 x 50 | 32, 12 | 0.9 | 100 | 25,000 | 200,000 | 0.4 | 100 ms |
| | 12 x 160 | 66, 200 | 1.1 | 100 | 100,000 | 900,000 | 0.5 | 250 ms |

Its first level filled moves a maker by no more than its half spread, which is what
ADR 0034 asks of the desks (`skew x size <= half spread x limit`). The makers of spot
traded 3 to 5 % of its lots with each other in the four seeds, and up to 6 % in the sixteen
others below.

The far makers show their lots in few levels with a wide step. Every level is an order to replace at each mark, at the
same instant as those of everybody else, and the levels behind the first ones almost never
trade one by one.

**Lots past the limit.** `past_limit` (`pastLimit` in the roster, "Lots past the limit" in the
panel) is what a maker still takes once it is at its limit, with its quotes where the limit
put them. A maker leans by its position over its limit, so the limit sets two things at once: how far a book
moves with a given order, which is what opens the distance an arbitrageur closes, and how much the book takes
before it is empty. A future held 21,200 lots in its extra makers, 212,000 USDC, and an account with more than
that emptied it and liquidated others at a price of its own ("Moving the mark on purpose", below). With the limit itself at
500,000 lots the attack loses too, but the lean per lot all but goes: the arbitrageurs made 6 to 26
USDC a run together, where they make 8 to 194 with the lots past it, and one had nothing to do in a seed. The
lots past the limit are real: they rest in the book, anybody can take them, and the account of the maker holds
the money for them. A maker without them, which is every saved one, stops at its limit.

### 2. A weight of the fair price

A maker has one more parameter, `fair_weight` (`fairWeight` in the roster,
"Weight of the fair price" in the panel), from 0 to 1. It quotes around

    mark - weight x (mark - fair)

where `fair` is the index with its carry to the expiry for a future, and the
index for the perpetual. On spot the mark is the index, so it changes nothing. At 0
the maker is the one there was. The extra makers of the futures and of the perpetual
have 1; the base makers have none.

It is public information only: the index and the days left. A maker with it
knows that its book is away from the others, so its lean, and not its mark,
is what opens the distance, and the lean goes when the position does. In the
versions of this market tried without it, a future went up to 178 basis points
from the index with its carry, and the arbitrageurs lost up to 1,449 USDC in a
run.

### 3. Large orders, in one book at a time

Six more noise traders. The larger the order, the rarer: a heavy tail.

| book | mean gap | lots |
|---|---:|---:|
| spot | 30 s, 75 s, 240 s | 500 to 3,000, 3,000 to 8,000, 8,000 to 20,000 |
| one future, drawn at each order | 60 s, 130 s, 300 s | 200 to 800, 800 to 2,500, 2,500 to 8,000 |

A large order takes several levels of every maker of one book and of no other.
The makers that sold it lean up, the other books do not, and that is the
distance an arbitrageur closes. They are traders as the others: they pay the
fees, go through the collar and the band, follow the activity of the market and
do not know who is there.

An order on spot counts for the activity (`scenarios.md`) from 5,000 lots, and
not from 450: each of these would otherwise start a burst.

### 4. The arbitrageurs

| actor | pair | threshold, USDC a package | package, XYZ | looks every | latency |
|---|---|---:|---:|---:|---|
| `arb-relation-1` | perpetual against spot | 0.05 | 1 | 100 ms | short |
| `arb-relation-2` | future against spot | 0.1 | 0.5 | 500 ms | middle |
| `arb-relation-3` | future against spot | 0.3 | 1 | 1 s | long |
| `arb-relation-4` | perpetual against spot | 0.06 | 1 | 200 ms | middle |
| `arb-relation-5` | future against spot | 0.05 | 0.25 | 200 ms | short |
| `arb-relation-6` | future against spot | 0.13 | 0.5 | 500 ms | long |
| `arb-relation-7` | perpetual against spot | 0.05 | 1 | 500 ms | middle |

The latencies are about 0.3 ms, 3 to 5 ms and 40 to 60 ms for each of market data, order and report. Their taker fee is 0.25 basis points and not 1:
fees already differ by account since version 17 of the manifest, and a firm of
this volume has the lowest tier of a real venue. The base parity arbitrageur
(account 31), which asks for 1 XYZ of options where 0.5 rest, never traded: the
hosted market does not have it.

They start early. The first version had three of parity, two of cash and carry (0.3 and 0.8 USDC a package) and
two of the perpetual basis (0.08 and 0.1), and after 10 minutes of a run up to five of the seven had not traded. What they
ask for now is what a book opens in the first minutes, with the fee of both legs already counted. In the
twenty runs below the first fill of each comes after 0.2 to 11 minutes, 2 in the median.

**None is of parity.** Put, call and future are in line while the options and their future are quoted around the
same mark. An edge above the half spreads of the two options exists only while the mark of the future is
outside the quotes of its own book by more than those, and section 6 is there to end that. Flow
on the options does not open it either, since their maker quotes them all from one surface. So an arbitrageur
of parity had no fill in many runs by design, and not for want of a better threshold. The type stays in the panel.

### 5. The marks of the options stay inside their quotes

A maker of several books requotes a series when its mark moved by half of its half
spread (ADR 0034). One that holds lots of the series leans, so its quotes are not
centred: in production a series quoted 196.08 / 197.66 had marks of 196.01, 195.90, 196.03 and
195.86 in three seconds, outside or at the edge of the bid, and was not requoted (QA
N251). It now also requotes a series when its mark is outside its own resting bid and ask, and
the new quotes would hold it. If the lean alone keeps the mark outside, a requote would move
the quotes at each mark and gain nothing, so there is none; the same for a side the limit keeps
away, which until now made the other side move at every mark.

The maker of the options every run has (account 21) is not changed.

### 6. The mark of a future follows its book in seconds

The mark of a future is the index with its carry plus an average of the distance of the middle
of its book from it. The average had a half life of 60 s, that of the perpetual. With makers that
quote around the fair price and lean, the middle moves by several basis points when a large order
takes one side, and it is back in seconds or in a few minutes; the average answered a minute later, in both
directions. So the mark was outside the best bid and ask in 3 to 84 % of the readings, and an
account saw a result, a margin and a liquidation price at a price the book did not have.

`RFullConfig::futures_basis` is the rule of the futures alone, and the hosted market has a half life of
5 s (`LIVE_FUTURES_BASIS`). The perpetual keeps 60 s, and with it the funding. The widest valid book and the
quantity of the impact prices do not change. Two limits come with the 5 s, because a mark that follows the book in
seconds also follows an account that empties it ("Moving the mark on purpose", below):

- the average goes no further than 0.5 % of the index from the index with its carry, where it was 5 %;
- it moves no more than 0.01 % of the index at one mark, which is one basis point a second. The large orders on the futures also come half as often as in the first version of
this market, which had the gaps of 30, 65 and 150 s.

A fast mark needs makers that know the fair price. Where all of them quote around the mark, a mark
that follows the book in seconds takes them with it, and the book drifts: with the actors of
1.2.115 and 5 s, the nearest future went to 73 basis points from the index with its carry. So a roster in
which no extra maker of the futures has a weight of the fair price keeps the 60 s and the 5 %.

The rule is decided when a run starts, from the roster it starts with, and a change of the actors of the run under way
(ADR 0033) does not touch it: it is part of the configuration the manifest records, and a replay needs it.
So if the last maker with a weight is taken out of a run with 5 s, the rest of that run has a fast mark without
makers that know the fair price. The limit of distance is what bounds that: with the actors of 1.2.115 and
the 5 s forced on them, a future stays within 50 basis points of the index with its carry, and it does reach them
in three of the four seeds. The next run starts with the 60 s. The other way, a maker with a weight that
joins a run with 60 s, leaves the mark slow until the next run, as in the first version of this market.

### 7. What it applies to

- `RFullConfig::hosted_market`: the `serve` presets `seconds` and `short`. The
  execution environment (ADR 0030) keeps `live_market`, with `LAYERED`, 1 basis
  point and account 31.
- **Manifest.** A run with a weight above zero, with lots past a limit, with a maker that requotes by the
  rule of section 5, or with the rule of section 6, writes version 25: the version and the
  bytes of the same run without them, then the weight and the lots of each linear maker, for each maker of several books whether it
  has the rule of section 5, and the half life and the two limits of section 6. Without any, every run writes what it
  wrote. The block inside is of version 24 when the run has the slippage cap of options (ADR 0014), and the reserve accounts of
  version 23 go around version 25. An earlier run, of versions 21 and 22 too, replays from its own and keeps its rule.
- **Stored rosters.** A deployment with one keeps its actors and every parameter
  of them; a maker without `fairWeight` or `pastLimit` has 0. Four things of the build are not
  in a roster and do change for it: the fee of its arbitrageurs, the size from
  which an order on spot counts for the activity, account 31, which goes, and the rule
  of section 5.
  With the factory roster of 1.2.115 stored, the arbitrageurs made +1.18 / +1.52 / -2.42 / -1.13
  USDC in the four seeds, against +3.29 / -2.22 / -5.70 / -5.09 before. It gets
  the new market with "Factory settings".
- The continuity identity is the same, so the first run continues the last one.

## Measured

Runs of 1,200 simulated seconds, seeds 11 / 23 / 5 / 42, results at the mark in
USDC with fees and without funding (`examples/actors_probe.rs`).

Fills of every linear maker, its share of its book now, and its result now:

| maker | fills before | fills now | share now, % | result now |
|---|---:|---:|---:|---:|
| spot base | 1075 / 920 / 301 / 752 | 4010 / 2468 / 863 / 2236 | 7 / 7 / 7 / 7 | 106 / 48 / 9 / 50 |
| spot 1 | 40921 / 25577 / 9629 / 24366 | 26937 / 16752 / 6815 / 16125 | 46 / 49 / 52 / 50 | 21 / 13 / 3 / 11 |
| spot 2 | 156 / 3 / 445 / 283 | 16869 / 9394 / 3668 / 8972 | 29 / 27 / 28 / 28 | 113 / 63 / 15 / 58 |
| spot 3 | 0 / 0 / 0 / 0 | 10982 / 5723 / 1752 / 4955 | 19 / 17 / 13 / 15 | 149 / 102 / 26 / 55 |
| perpetual base | 3606 / 1978 / 695 / 1910 | 392 / 287 / 132 / 253 | 1 / 1 / 1 / 1 | 426 / 561 / -24 / 193 |
| perpetual 1 | 59914 / 35882 / 12902 / 34523 | 24178 / 13966 / 5232 / 12999 | 46 / 47 / 48 / 47 | 3556 / 2020 / 746 / 1856 |
| perpetual 2 | 124 / 32 / 33 / 42 | 17973 / 10089 / 3709 / 9572 | 34 / 34 / 34 / 35 | 5179 / 2828 / 1245 / 2571 |
| perpetual 3 | 38 / 7 / 3 / 6 | 6594 / 3626 / 1302 / 3430 | 13 / 12 / 12 / 12 | 2808 / 1507 / 862 / 1186 |
| perpetual 4 | 1 / 0 / 0 / 0 | 2237 / 1043 / 358 / 965 | 4 / 4 / 3 / 3 | 1515 / 778 / 558 / 430 |
| perpetual 5 | 0 / 0 / 0 / 0 | 483 / 283 / 82 / 298 | 1 / 1 / 1 / 1 | 694 / 344 / 494 / 141 |
| perpetual 6 | 0 / 0 / 0 / 0 | 409 / 194 / 102 / 191 | 1 / 1 / 1 / 1 | 1698 / 319 / 388 / -47 |
| future 1 base | 9099 / 5339 / 1831 / 5277 | 2936 / 1746 / 474 / 1603 | 25 / 26 / 21 / 26 | 8 / 40 / 5 / 28 |
| future 1 1 | 206 / 128 / 67 / 105 | 3637 / 2120 / 902 / 1957 | 31 / 32 / 40 / 32 | 21 / 10 / 6 / 8 |
| future 1 2 | 0 / 0 / 0 / 0 | 3706 / 2114 / 684 / 1866 | 32 / 32 / 30 / 30 | 76 / 33 / 22 / 11 |
| future 1 3 | 0 / 0 / 0 / 0 | 1372 / 721 / 204 / 752 | 12 / 11 / 9 / 12 | 78 / 30 / 23 / -3 |
| future 2 base | 9139 / 5497 / 1796 / 5341 | 2491 / 1509 / 420 / 1462 | 23 / 24 / 20 / 24 | 26 / 8 / -3 / 14 |
| future 2 1 | 121 / 116 / 36 / 78 | 3822 / 2182 / 927 / 2021 | 35 / 34 / 43 / 33 | 17 / 11 / 7 / 10 |
| future 2 2 | 1 / 0 / 0 / 0 | 3514 / 1908 / 614 / 1866 | 32 / 30 / 29 / 31 | 22 / 30 / 26 / 16 |
| future 2 3 | 0 / 0 / 0 / 0 | 1202 / 769 / 189 / 707 | 11 / 12 / 9 / 12 | 2 / 29 / 31 / 10 |
| future 3 base | 9238 / 5367 / 1867 / 5319 | 2652 / 1474 / 665 / 1838 | 23 / 24 / 27 / 30 | 12 / 8 / 17 / -12 |
| future 3 1 | 141 / 106 / 51 / 103 | 3926 / 2201 / 874 / 1749 | 34 / 35 / 35 / 28 | 16 / 7 / -4 / 10 |
| future 3 2 | 0 / 0 / 0 / 0 | 3608 / 1854 / 663 / 1731 | 31 / 30 / 27 / 28 | 9 / -10 / -65 / 30 |
| future 3 3 | 0 / 0 / 0 / 0 | 1297 / 706 / 263 / 850 | 11 / 11 / 11 / 14 | -19 / -29 / -90 / 34 |
| future 4 base | 9366 / 5383 / 1903 / 5146 | 2927 / 1770 / 473 / 1591 | 25 / 28 / 21 / 27 | -13 / 20 / 11 / 26 |
| future 4 1 | 180 / 102 / 66 / 88 | 3721 / 2053 / 919 / 2005 | 32 / 32 / 40 / 34 | 13 / 7 / 6 / 10 |
| future 4 2 | 0 / 0 / 0 / 0 | 3567 / 2008 / 616 / 1734 | 30 / 31 / 27 / 29 | -6 / -3 / 18 / 17 |
| future 4 3 | 0 / 0 / 0 / 0 | 1549 / 582 / 285 / 652 | 13 / 9 / 12 / 11 | -23 / -19 / 21 / 7 |
| future 5 base | 9266 / 5404 / 1925 / 5351 | 3059 / 1801 / 483 / 1615 | 25 / 27 / 21 / 25 | -45 / 55 / -2 / 16 |
| future 5 1 | 122 / 120 / 65 / 115 | 3763 / 2201 / 958 / 2046 | 31 / 33 / 41 / 32 | 21 / 13 / 6 / 13 |
| future 5 2 | 0 / 0 / 0 / 0 | 3803 / 2027 / 661 / 1955 | 31 / 30 / 28 / 31 | 76 / 50 / 22 / 43 |
| future 5 3 | 0 / 0 / 0 / 0 | 1561 / 682 / 220 / 740 | 13 / 10 / 9 / 12 | 86 / 48 / 21 / 46 |

The fewest in a run is 82. No maker passes 52 % of its book, by this count, or 53 % of the fills that rested.

The arbitrageurs, which had 41 / 12 / 40 / 41 fills and +3.29 / -2.22 / -5.70 /
-5.09 USDC together, all of `arb-relation-1`:

| actor | fills | first fill, minute | result |
|---|---:|---:|---:|
| `arb-relation-1` | 875 / 582 / 126 / 290 | 2.1 / 2.3 / 4.9 / 1.1 | 23.74 / 23.16 / 6.57 / 8.64 |
| `arb-relation-2` | 1079 / 713 / 75 / 631 | 1.2 / 0.8 / 4.8 / 1.6 | 38.31 / 9.87 / 2.14 / 20.44 |
| `arb-relation-3` | 184 / 163 / 36 / 121 | 1.3 / 2.3 / 7.0 / 1.8 | 1.81 / 0.14 / -0.78 / 0.44 |
| `arb-relation-4` | 694 / 566 / 160 / 251 | 5.2 / 2.3 / 4.8 / 1.2 | 1.68 / -2.30 / -1.37 / 1.49 |
| `arb-relation-5` | 2650 / 1872 / 198 / 1683 | 1.2 / 0.8 / 4.8 / 1.6 | 62.12 / 21.97 / 2.38 / 29.20 |
| `arb-relation-6` | 479 / 469 / 170 / 388 | 1.3 / 0.3 / 3.4 / 1.2 | 2.69 / -3.21 / -1.78 / -0.63 |
| `arb-relation-7` | 122 / 80 / 21 / 55 | 5.7 / 2.3 / 4.8 / 1.3 | 1.55 / 1.59 / 0.77 / -0.21 |
| together | | | 131.91 / 51.22 / 7.93 / 59.37 |

The result of an arbitrageur is at the mark when the run ends, with its position open, and that
is most of it. So the sign of one run is not assured, and that of one arbitrageur less. Sixteen more seeds, 7, 101, 1, 77, 2, 3, 4,
2024, 31, 90, 13, 99, 201, 202, 203 and 204, gave 40, 81, 194, 9, 31, 50, 16, 14, 39, 47, 80, -34, 94, 16, 212 and 28
USDC together: positive in 15. In seed 99 the four of cash and carry end 58 USDC down with what they hold of the futures.
The roster was chosen with the first four of the sixteen and the four of the tables; the other twelve were run once, after it.
The fewest fills of a maker in the sixteen was 93, and every arbitrageur traded in all of them.

How many of the seven had no fill yet, first version and now:

| seed | 11 | 23 | 5 | 42 | 7 | 101 | 77 | 1 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| after 5 minutes, before | 6 | 0 | 5 | 4 | 5 | 3 | 5 | 4 |
| now | 2 | 0 | 1 | 0 | 1 | 0 | 2 | 1 |
| after 10 minutes, before | 4 | 0 | 5 | 4 | 4 | 3 | 5 | 3 |
| now | 0 | 0 | 0 | 0 | 0 | 0 | 1 | 0 |
| after 20 minutes, before | 0 | 0 | 4 | 0 | 4 | 3 | 4 | 2 |
| now | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |

In two of the other twelve, 2 and 2024, the market is quiet at first and all seven wait more than 5 minutes.

The market:

| | before | now |
|---|---:|---:|
| median spread, spot, bps | 1.10 | 1.00 |
| perpetual | 1.10 | 1.09 to 1.10 |
| futures | 2.06 to 2.11 | 1.30 to 1.40 |
| option above 5 USDC, % of the mark | 0.81 | 0.81 |
| volatility of the index, a year, from 1 s, % | 88 / 83 / 82 / 85 | 91 / 85 / 82 / 84 |
| from 60 s, % | 83 / 78 / 81 / 69 | 89 / 74 / 78 / 71 |
| range of the index, bps | 107 / 68 / 106 / 60 | 111 / 71 / 103 / 62 |
| variation of the volume of a minute, perpetual | 0.47 / 0.26 / 0.58 / 0.47 | 0.47 / 0.18 / 0.60 / 0.36 |
| spot | 0.47 / 0.26 / 0.44 / 0.39 | 0.62 / 0.76 / 1.00 / 0.50 |
| futures | 0.30 to 0.91 | 0.39 to 1.96 |
| lots of the nearest future between two makers, % | 17 / 15 / 20 / 20 | 13 / 10 / 22 / 15 |
| orders a second, estimate | 4,187 | 2,752 |
| inputs of the venue a second, mean | 2,079 / 1,930 / 1,794 / 1,920 | 2,324 / 2,072 / 1,834 / 2,043 |
| in the busiest second | 4,733 / 4,773 / 4,660 / 4,684 | 4,190 / 3,795 / 3,233 / 3,416 |
| in the busiest 20 ms of a second, median | 1,634 / 1,595 / 1,572 / 1,604 | 1,705 / 1,680 / 1,667 / 1,677 |
| the same, 99 of 100 seconds below | 3,601 / 3,409 / 3,398 / 3,426 | 2,678 / 2,669 / 2,652 / 2,670 |

The volatility from 60 s has 20 returns a run, so its error is about 16 %; the largest difference is 10 %.
From 1 s it is 2 %.

The marks of a step reach everybody at once, so the busiest 20 ms of a second is what the host must
absorb. The mean load is 2 to 12 % above, and the worst bursts a quarter below.

The mark of a series outside its best bid and ask, of the series worth a tick or
more, every 2.1 s and never on the step of the marks, in the expiry with the
most of it: 0.42 / 0.11 / 0.15 / 0.21 % of the readings before, and 0.21 / 0.11 /
0.14 / 0.11 % now. Over all the expiries it is 0.07 / 0.02 / 0.03 / 0.03 % before and
0.02 / 0.01 / 0.02 / 0.01 % now. The rule of section 5 does it, and it costs no load: with the actors of
before, as a stored roster has them, the worst expiry goes from 0.42 / 0.11 / 0.15 / 0.21 % to 0.28 /
0.13 / 0.14 / 0.17 %, and the inputs a second from 2,079 / 1,930 / 1,794 / 1,920 to 2,052 / 1,931 /
1,789 / 1,890. With the new makers in an earlier form, without the rule, it was 0.47 / 0.62 / 0.16 / 0.20 %.

A run by `serve` at the highest speed and its replay, which is the work of the
verifier, on the shared Linux host of ADR 0034, whose row of the factory roster is
"before":

| seed | | run, wall | run, peak | replay, peak | replay, wall | folder |
|---|---|---:|---:|---:|---:|---:|
| 42 | before | 295 s | 486 MB | 443 MB | 132 s | 671 MB |
| 42 | now | 141 s | 609 MB | 654 MB | 59 s | 705 MB |
| 11 | before | 250 s | 537 MB | 493 MB | 131 s | 774 MB |
| 11 | now | 149 s | 712 MB | 779 MB | 68 s | 855 MB |

The estimate of orders falls and the cost rises: the estimate counts levels, and
there are fewer, but the makers now trade, and a fill is an order more. A run is
8 times faster than the clock. The times vary with what else the host does, and those of "now" have the
faster core of 1.2.118 and later, which those of "before" do not: with 1.2.117 and the first version they were 248 and 262 s.

**The limit of orders does not bound the folder.** ADR 0034 measured at most
1.5 GB at 7,300 orders a second. With 43 more retail traders of an order every 50
ms in the five kinds of book (7,222 by the estimate), seeds 11 and 42 wrote 7.6
and 5.6 GB of tape, at 10,417 and 8,329 orders a second. It is not of this change: the
market before it, with 30 of them (7,187), wrote 6.4 and 4.7 GB. The activity of the
market multiplies the rate of every retail trader, by up to six, and the
estimate does not count it.

## The mark of the futures

Ten readings a second, from 1,200 s of each seed, of the five futures. "Far" is from the mark to the
nearest best price when it is outside. An episode is a run of readings outside on one side.

| seed | future | first: outside, % | far, bps: median / 90 % / most | episode, s: median / 90 % / most | time under the bid, % | now: outside, % | far, bps | episode, s | time under the bid, % |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 11 | 1 | 45 | 1.0 / 3.6 / 6.1 | 1 / 6 / 278 | 61 | 18 | 0.2 / 0.9 / 2.8 | 1 / 4 / 31 | 47 |
| 11 | 2 | 49 | 0.6 / 3.1 / 5.8 | 1 / 8 / 125 | 37 | 10 | 0.2 / 0.5 / 1.4 | 1 / 5 / 11 | 44 |
| 11 | 3 | 45 | 1.2 / 2.3 / 4.4 | 0 / 4 / 262 | 51 | 11 | 0.2 / 0.7 / 3.6 | 1 / 3 / 18 | 41 |
| 11 | 4 | 84 | 0.8 / 3.4 / 6.3 | 1 / 14 / 268 | 52 | 15 | 0.2 / 2.0 / 4.6 | 1 / 4 / 34 | 46 |
| 11 | 5 | 73 | 1.2 / 4.0 / 8.1 | 1 / 75 / 372 | 47 | 19 | 0.3 / 2.3 / 5.8 | 1 / 4 / 36 | 44 |
| 23 | 1 | 74 | 2.0 / 4.2 / 7.9 | 1 / 47 / 314 | 59 | 13 | 0.2 / 1.2 / 4.2 | 1 / 4 / 34 | 56 |
| 23 | 2 | 57 | 0.8 / 2.4 / 5.3 | 1 / 4 / 172 | 57 | 8 | 0.1 / 0.4 / 1.0 | 1 / 3 / 7 | 43 |
| 23 | 3 | 66 | 1.1 / 4.1 / 6.5 | 1 / 8 / 282 | 56 | 10 | 0.2 / 0.4 / 2.2 | 1 / 5 / 22 | 28 |
| 23 | 4 | 73 | 0.6 / 1.6 / 4.7 | 1 / 15 / 350 | 87 | 14 | 0.3 / 1.4 / 4.7 | 1 / 6 / 40 | 42 |
| 23 | 5 | 79 | 0.7 / 1.4 / 3.6 | 1 / 7 / 314 | 57 | 12 | 0.2 / 1.1 / 3.5 | 1 / 5 / 34 | 46 |
| 5 | 1 | 41 | 1.0 / 2.1 / 3.5 | 1 / 14 / 424 | 100 | 7 | 0.1 / 0.3 / 0.4 | 1 / 4 / 9 | 67 |
| 5 | 2 | 3 | 0.1 / 0.4 / 0.5 | 1 / 5 / 18 | 3 | 6 | 0.1 / 0.3 / 0.6 | 1 / 3 / 9 | 70 |
| 5 | 3 | 67 | 0.6 / 1.3 / 3.1 | 1 / 32 / 292 | 89 | 12 | 0.2 / 1.4 / 3.8 | 1 / 4 / 42 | 66 |
| 5 | 4 | 8 | 0.2 / 1.0 / 1.4 | 1 / 3 / 31 | 97 | 7 | 0.1 / 0.3 / 0.6 | 1 / 4 / 13 | 62 |
| 5 | 5 | 3 | 0.2 / 0.6 / 0.7 | 1 / 7 / 14 | 3 | 6 | 0.1 / 0.2 / 0.5 | 1 / 4 / 7 | 61 |
| 42 | 1 | 65 | 0.6 / 2.1 / 3.7 | 1 / 15 / 237 | 51 | 12 | 0.2 / 0.9 / 3.2 | 1 / 4 / 22 | 45 |
| 42 | 2 | 31 | 0.3 / 1.0 / 2.4 | 1 / 3 / 175 | 15 | 10 | 0.1 / 0.5 / 2.1 | 1 / 3 / 20 | 32 |
| 42 | 3 | 40 | 0.9 / 2.9 / 4.8 | 1 / 4 / 210 | 36 | 14 | 0.2 / 1.7 / 4.5 | 1 / 4 / 32 | 31 |
| 42 | 4 | 50 | 0.3 / 0.7 / 2.2 | 1 / 10 / 97 | 10 | 11 | 0.2 / 0.6 / 2.4 | 1 / 5 / 20 | 22 |
| 42 | 5 | 71 | 1.1 / 2.8 / 4.1 | 1 / 21 / 394 | 53 | 12 | 0.2 / 1.5 / 3.8 | 1 / 4 / 24 | 39 |

The side is not always the same. In the first version one side had more than two thirds of the time in 8
of the 20, and which one changed with the future and the seed: it is the side of the last large
orders. It is so in 5 of the 20 now. Most episodes last about a second, a step of the mark. In the first
version the time was in the few that lasted minutes, up to seven; the longest is now 42 s.

Six variants were measured against the first version. The curve is what the arbitrageurs
earn against the time outside. "Worst" is the highest of the 20 futures and runs.

| | worst outside, % | median of the 20, % | far, 90 %, worst, bps | arbitrageurs together, USDC | arbitrageurs in 3 of 4 seeds |
|---|---:|---:|---:|---:|---:|
| first version | 84 | 53 | 4.2 | 127 / 378 / 6 / 49 | 7 of 7 |
| large orders on the futures half as large | 67 | 34 | 2.3 | 23 / 26 / 10 / 26 | 4 of 7 |
| the same, and a weight of 0.5 in the two larger makers | 78 | 40 | 2.8 | 37 / -16 / 7 / 28 | 4 of 7 |
| average of 10 s | 46 | 21 | 3.3 | 229 / 669 / 10 / 70 | 7 of 7 |
| average of 3 s | 29 | 24 | 1.9 | 277 / 368 / 13 / 41 | 6 of 7 |
| average of 5 s, large orders half as large | 21 | 13 | 1.4 | 31 / 115 / 10 / 21 | 4 of 7 |
| average of 5 s in the futures, large orders half as often: **chosen** | 19 | 12 | 2.2 | 43 / 128 / 11 / 62 | 7 of 7 |
| the same with the two limits of section 6: **the build** | 19 | 12 | 2.0 | 56 / 128 / 11 / 62 | 7 of 7 |

Changes of the actors alone do not reach it: with half the lots the worst is still 67 %, and a smaller weight
makes it worse, because a maker that follows the mark holds the book where its lean put it, away from the mark.
The limits change nothing in seeds 23, 5 and 42, to the last fill, nor in ten of the twelve others: they only act when
a book goes some eight basis points from its mark. The average alone goes from 84 % to 29 %, and below 5 s it follows each small order: in the
quiet seed 5 the time outside goes up again, from 0 to 19 % with 10 s to 17 to 21 % with 3 s. In the three rows before the
chosen one the perpetual had the same average, and its mark left its quotes more often for it: 6 to 7 % of the time
with 10 s, 14 to 17 % with 5 s and 25 to 30 % with 3 s, against 2 to 4 %. In the last two rows it keeps its own.

The eight rows are of the actors of the first version. With those of section 1 and the arbitrageurs of section 4 the
worst of the 20 is 19 % and the median 12 %, with the distance that one in ten of the readings passes at 2.3 basis points at most.

**A future can pass 19 % in a run.** In the sixteen other seeds the mark of a future is outside 6 to 26 % of the time: above 20 %
in one of the 80, the fourth future of seed 13. With the first actors it was 5 of 60. The distance that one in ten of the readings
outside passes is above 2 basis points in 5 of the 80, and 2.8 at most.

## Moving the mark on purpose

The first two tables are of the rule of the mark alone: the actors of the first version, and a liquidation that took prices up to 5 %
from the mark. The last part has the build, with its makers and the 1 % of ADR 0014.

The mark decides margin and liquidations, so a mark that follows its book faster is also one that an account can move
faster. `examples/mark_attack.rs` runs the market with one more account, which has 10,000,000 USDC and
pushes the book of the nearest future for 60 s, and compares it with the same run without it. It acts once a second, 5 ms
before the mark reads the book: the instant is known to all, and the makers have no time to come back. It is the worst case.

What limited it before this change: the mark reads the middle of the book and never the last trade; a book wider than
300 basis points does not count; the average was clamped at 5 % of the index; a limit order that would take is refused beyond
5 % from the mark (ADR 0027); and the makers of the book, which had some 45,000 lots (450,000 USDC) before their limits.

**Three ways to push**, with a half life of 60 s, with 5 s and nothing else, and with the rule of the build:

- *An order at rest* of one lot, a tick inside the best price of the other side: 0.4, 1.4 and 1.4 basis points at most. It
  is almost free, and it moves the middle by half a spread.
- *Market orders* of 2,000 lots each second, seeds 11 and 23: 7, 33 and 24 basis points at most. They lose 900 to 1,900, 500 to 1,500 and
  800 to 1,700 USDC.
- *One order larger than the book* at a price 50 or 300 basis points away, which takes all there is and stays as the best
  price, with one lot on the other side so that the account is both sides of the book. It is the strongest, and the
  table is of it: seeds 11, 23, 5 and 42, upward and downward, lowest to highest of the eight.

| | 60 s | 5 s | 5 s with the limits |
|---|---:|---:|---:|
| pushed to 50 bps: the mark moves, at most, bps | 23 to 27 | 69 to 86 | 45 to 55 |
| after 1 s / 5 s / 15 s, median, bps | 0.5 / 1.7 / 5 | 6 / 15 / 37 | 1 / 2 / 10 |
| result of the account when it has closed, USDC | -2,408 to -1,032 | -1,379 to -182 | -1,925 to -643 |
| most it gained on paper, as margin to open more, USDC | 0 | 915 to 1,940 | 0 to 768 |
| pushed to 300 bps: the mark moves, at most, bps | 122 to 143 | 315 to 322 | 45 to 55 |
| after 1 s / 5 s / 15 s, median, bps | 3 / 7 / 34 | 38 / 73 / 233 | 1 / 2 / 11 |
| result when it has closed, USDC | -8,373 to -6,509 | -5,083 to -3,699 | -10,535 to -8,589 |
| most it gained on paper, USDC | 0 | 4,383 to 5,116 | 0 |

So **an account does not raise its own result**: it loses in all of them. What it can have for some seconds is
margin. With 5 s alone that is up to 5,116 USDC on a position of about 400,000, and with 60 s none. With the limits
it is at most 768. An account cannot take money out of the venue, so it is only room for a larger position.

**To liquidate others.** The same push, with eight accounts that hold 100,000 lots each (1,000,000 USDC) against it, and 5,
10, 20, 30, 50, 100, 200 and 400 basis points of their position over the maintenance margin. The account that pushes
also rests an order just beyond its target, where the forced orders of the others end.

| | 60 s | 5 s | 5 s with the limits |
|---|---:|---:|---:|
| pushed to 60 bps: widest room liquidated that the run without the push leaves alone, bps | 50 | 100 | 50 |
| result of the account, USDC | -429 to 465 | -1,416 to 395 | 216 to 538 |
| pushed to 300 bps: widest room, bps | 20 | 400 | 50 |
| result of the account, USDC | 3,774 to 4,108 | -3,308 to 17,645 | 3,526 to 4,060 |
| position it is left with at the end, lots | 0 | 332,000 to 406,000 | 0 |

With 5 s alone it pays: in five of the eight runs an account 4 % over its maintenance margin is liquidated within 50 s, and
in the others one 2 % over it, where 60 s does not do it to one 30 basis points over. That is why the rule has limits. With them the reach is that of 60 s or a little more
(50 basis points against 20 with the far push), and the gain is that of 60 s: lower in seven of the eight runs pushed to 300 basis
points, by up to 9 %, and higher in the eight pushed to 60, by 13 to 645 USDC.

**What the limits do not solve, and 60 s did not either**: with 8,000,000 USDC of positions of others at the edge of their margin, a
push to 300 basis points gained about 4,000 USDC with any of the rules. It does not come from the mark but from the
liquidation: a forced order took prices up to 5 % from the mark, so it filled at the order the account left there.

**With a liquidation within 1 %** (ADR 0014 section 4.2, 1.2.121) the order of the account waits just inside that distance and
follows the mark. Against the makers of 1.2.119, whose extra ones held 552,000 lots of each future before their limits, it loses. Against the first version of this market, which held 21,200, it gained 466 USDC with 1,000,000 USDC of
others' positions, 1,710 with 2,000,000, 5,150 to 5,666 with 8,100,000 and 131,047 with 24,000,000: to empty the book was
cheap. What sets the price of the attack is how much the makers of a book can take in all, and not how much they show at once.
With the far maker of the futures of the market before this one at different limits, 8,100,000 USDC of others lost the account 30,974 USDC
at 500,000 lots, 9,107 at 250,000 and 3,096 at 125,000, and gained it 2,324 at 50,000.

The lots past the limit of section 1 bring each future to 1,021,200 in its extra makers, and the
perpetual to 1,542,560. The same attack against the build, from outside through the API of a served run, in three seeds:

| others' positions, USDC | lasts | result of the account, USDC |
|---:|---:|---:|
| 2,000,000 | 30 s | -122,204 / -125,735 / -135,159 |
| 8,100,000 | 30 s | -119,466 / -116,599 / -117,380 |
| 2,000,000 | 60 s | -174,905 / -168,406 / -182,617 |
| 8,100,000 | 60 s | -155,342 / -147,535 / -164,910 |

It loses in the twelve. The accounts it attacks lose too, 7,640 to 103,218 USDC together, as about half of their positions is
liquidated; all of them end above their margin. An account from outside does not act at the same instants in two runs, so the figures vary: an earlier round of the twelve gave -95,724 to -181,864. The same with `mark_attack --victims --follow`, seeds 11, 23
and 5: -192,250 / -182,771 / -173,220 with 2,000,000 and -156,859 / -142,334 / -143,111 with 8,100,000, where
the first version gave 1,799 to 2,082 and 4,139 to 4,244. More than 8,100,000 USDC at the edge was not measured
against the build: the gain grows with it and the cost does not, so there is an amount that pays.

What it costs to keep a book empty for 60 s as far as 90 basis points from the mark, in USDC (`mark_attack --way drain`,
seeds 11, 23 and 5; the first version in 11 and 23, and the fourth future of 1.2.119 too):

| book | makers of 1.2.119 | first version | build |
|---|---:|---:|---:|
| first future | -29,463 / -19,562 / -25,219 | -2,269 / -1,446 | -37,418 / -19,906 / -32,495 |
| fourth future | -29,694 / -18,784 | -1,897 / -929 | -38,050 / -19,716 / -33,002 |
| perpetual | -538,379 / -488,577 / -553,970 | -213,839 / -205,133 | -858,541 / -775,272 / -830,527 |
| spot | -6,143 / -9,198 / -6,768 | -12,907 / -14,496 | -16,984 / -20,574 / -16,653 |

The accounts at the edge of their margin are only in the probe. A lockstep run refuses external
accounts, and for the runs with them that check was taken out of the build that measured them.

## What it costs

- **The middle of a book is further from its mark.** That is the opportunity,
  and it is not free. The mark of a future was outside its best bid and ask in 0
  to 11 % of the readings, and is now in 6 to 19 % of them, and up to 26 % in other seeds (above); spot, whose mark is
  the index, goes from 36 to 94 % to 80 to 88 %. The mark of the nearest future was at most about 5 basis
  points from the index with its carry for 99 % of the time, and is now up to
  8.5.
- **A mark of a future that follows its book in seconds** is easier to move by an account
  that moves the book. The two limits of section 6 keep that to what 60 s allowed, or close to it (above). In exchange, if the
  futures really traded more than 0.5 % from the index with its carry, the mark would not follow them.
- **Nobody trades parity.** The options follow the mark of their future, and an arbitrageur of parity earns
  when the book of the future is away from that mark, which is what section 6 takes away.
- **The far makers can end a run with a large position.** Their accounts hold the money for the lots past their limits,
  so a push that is not reversed is a loss of theirs and not of the venue.
- A run writes more: see the table.
- The closest maker of each book and the base makers of the perpetual and of
  the futures earn less than they did: the others have their flow.

## Tried and left

- **Calendars** (one future against another). They lost in every form: -44 to
  -55 USDC a run with a threshold of 0.1 USDC, -12 to -57 with 0.4. Both legs pay
  a spread, and what they close comes back more slowly than a run lasts. The
  build has none. The type stays in the panel for who wants it. It would need
  orders that wait in the book for one of the legs.
- **Parity.** Three arbitrageurs on the nearest future had 47 / 61 / 0 / 49 fills together in the four seeds and ended within 0.1 USDC
  of zero, with the first fill after 5 to 16 minutes or none. On the second future one had 293 / 15 / 0 / 0 fills and on the third 33 /
  188 / 0 / 0, with the slow mark of the first version. Lower thresholds do not help: see section 4.
- **A larger limit in the place of lots past it**: 500,000 lots in the far maker of the futures. The attack loses, but the
  arbitrageurs made 26 / 20 / 6 / 18 USDC in the four seeds and 7 / 8 / 7 / 20 in four more, they started later, and one did
  not trade in seed 5.
- **A near maker that is also deep**, or one more of them behind the far one: the book hardly moved, cash and carry had nothing
  to close, and the mark of a future was outside its quotes up to 28 to 30 % of the time.
- **Large orders more often**, so that the arbitrageurs start before: no clear gain in the first fills.
- **The large orders without the makers**, or the makers without the orders:
  with the first the far makers still had no fill, with the second the
  arbitrageurs had nothing to do.
- **Half the skew on the futures**: -288 and -33 USDC in two seeds. With
  smaller orders as well: -4 in one. The arbitrageurs take the lean, and with
  less of it the distance does not close before the run ends.
- **A fee of 0.5 basis points**: positive in the four seeds, 1.7 USDC in
  the worst, and -11 in a fifth.
- **Large orders that excite the activity**: bursts on bursts, and -43 to -1,512
  USDC for the arbitrageurs.
- **Less room for cash and carry**, to lose less when the distance opens: thresholds of 0.6 and 1
  USDC and 400 and 200 packages. The nearest future went to 39 basis points from the
  index with its carry and they lost 600 USDC in seed 23. They are what closes it.
- **More room**: with packages of 1 XYZ for the second, the third did not trade in most runs; with
  packages of 2 for the third, -3 USDC in seed 5 and a loss in two of eight more.
- **Large orders on the futures 0.6 times as large**: parity did not trade in two of the four seeds.
- **Even fewer levels**: 2 % less load, and more trades between makers of the nearest future.

## Not done

- The result of an arbitrageur is at the mark when the run ends. A future
  against spot is a trade to hold to the expiry, and the position left open
  explains most of the spread between seeds.
- The profit of a single arbitrageur in one run is not assured, and should not be.
- No maker changes its parameters with what it earns.
- The estimate of orders does not count the activity of the market (above).
- With enough positions of others at the edge of their margin at once an attack on them still pays (above, and ADR 0014 section 4.2).
- No arbitrageur of parity or of calendars: see "Tried and left".
