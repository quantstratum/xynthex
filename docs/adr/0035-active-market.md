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
twenty runs below the first fill of each comes after 0.2 to 11 minutes, and one after 20, 2 in the median.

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
USDC with fees and without funding (`examples/actors_probe.rs`). "Now" is the build with the impact
of ADR 0017 section 2.2, by which 1,000 XYZ move the index about 8 basis points and not 30, and the makers quote ahead
of the marks. Where the text says so, a figure is from before it.

Fills of every linear maker, its share of its book now, and its result now:

| maker | fills before | fills now | share now, % | result now |
|---|---:|---:|---:|---:|
| spot base | 1075 / 920 / 301 / 752 | 3286 / 2135 / 858 / 2164 | 7 / 7 / 7 / 7 | 82 / 44 / 11 / 46 |
| spot 1 | 40921 / 25577 / 9629 / 24366 | 20893 / 15502 / 6616 / 14098 | 46 / 49 / 54 / 49 | 17 / 12 / 4 / 9 |
| spot 2 | 156 / 3 / 445 / 283 | 13308 / 8861 / 2919 / 8199 | 29 / 28 / 24 / 28 | 87 / 56 / 16 / 53 |
| spot 3 | 0 / 0 / 0 / 0 | 7668 / 4952 / 1841 / 4536 | 17 / 16 / 15 / 16 | 111 / 91 / 31 / 30 |
| perpetual base | 3606 / 1978 / 695 / 1910 | 272 / 187 / 126 / 199 | 1 / 1 / 1 / 1 | 124 / 197 / 78 / 118 |
| perpetual 1 | 59914 / 35882 / 12902 / 34523 | 18240 / 12873 / 4912 / 11586 | 46 / 47 / 49 / 48 | 2692 / 1894 / 703 / 1682 |
| perpetual 2 | 124 / 32 / 33 / 42 | 13475 / 9262 / 3466 / 8268 | 34 / 34 / 34 / 34 | 4055 / 2834 / 1143 / 2365 |
| perpetual 3 | 38 / 7 / 3 / 6 | 5045 / 3378 / 1057 / 2999 | 13 / 12 / 11 / 12 | 2186 / 1555 / 735 / 1142 |
| perpetual 4 | 1 / 0 / 0 / 0 | 1576 / 1052 / 326 / 844 | 4 / 4 / 3 / 3 | 992 / 764 / 520 / 543 |
| perpetual 5 | 0 / 0 / 0 / 0 | 443 / 242 / 95 / 249 | 1 / 1 / 1 / 1 | 199 / 293 / 409 / 67 |
| perpetual 6 | 0 / 0 / 0 / 0 | 346 / 223 / 75 / 192 | 1 / 1 / 1 / 1 | 387 / 353 / 586 / -235 |
| future 1 base | 9099 / 5339 / 1831 / 5277 | 2092 / 1738 / 457 / 1553 | 24 / 27 / 22 / 28 | 6 / 45 / 13 / 3 |
| future 1 1 | 206 / 128 / 67 / 105 | 3004 / 1788 / 835 / 1626 | 34 / 28 / 40 / 29 | 17 / 7 / 6 / 7 |
| future 1 2 | 0 / 0 / 0 / 0 | 2750 / 1901 / 551 / 1599 | 31 / 30 / 26 / 29 | 53 / 20 / 21 / 13 |
| future 1 3 | 0 / 0 / 0 / 0 | 985 / 903 / 238 / 737 | 11 / 14 / 11 / 13 | 59 / 14 / 22 / 9 |
| future 2 base | 9139 / 5497 / 1796 / 5341 | 1691 / 1267 / 390 / 1243 | 20 / 21 / 19 / 23 | 10 / 16 / 2 / 18 |
| future 2 1 | 121 / 116 / 36 / 78 | 3058 / 2203 / 887 / 1928 | 36 / 37 / 44 / 36 | 13 / 12 / 6 / 9 |
| future 2 2 | 1 / 0 / 0 / 0 | 2689 / 1831 / 547 / 1620 | 32 / 31 / 27 / 30 | 10 / 31 / 26 / 16 |
| future 2 3 | 0 / 0 / 0 / 0 | 968 / 664 / 190 / 613 | 12 / 11 / 9 / 11 | -9 / 29 / 32 / 7 |
| future 3 base | 9238 / 5367 / 1867 / 5319 | 2066 / 1306 / 607 / 1461 | 23 / 22 / 26 / 27 | 11 / 13 / 13 / -7 |
| future 3 1 | 141 / 106 / 51 / 103 | 2969 / 2046 / 840 / 1752 | 34 / 35 / 36 / 32 | 13 / 8 / -4 / 10 |
| future 3 2 | 0 / 0 / 0 / 0 | 2827 / 1865 / 593 / 1608 | 32 / 32 / 25 / 29 | 16 / -2 / -57 / 34 |
| future 3 3 | 0 / 0 / 0 / 0 | 977 / 614 / 290 / 686 | 11 / 11 / 12 / 12 | 3 / -16 / -80 / 49 |
| future 4 base | 9366 / 5383 / 1903 / 5146 | 2438 / 1553 / 394 / 1299 | 27 / 26 / 18 / 24 | 42 / -11 / 2 / 12 |
| future 4 1 | 180 / 102 / 66 / 88 | 2775 / 1867 / 887 / 1912 | 30 / 31 / 41 / 36 | 14 / 3 / 6 / 9 |
| future 4 2 | 0 / 0 / 0 / 0 | 2611 / 1782 / 674 / 1610 | 29 / 30 / 32 / 30 | 36 / -43 / 24 / 11 |
| future 4 3 | 0 / 0 / 0 / 0 | 1306 / 745 / 184 / 484 | 14 / 13 / 9 / 9 | 43 / -60 / 26 / 3 |
| future 5 base | 9266 / 5404 / 1925 / 5351 | 2368 / 1521 / 400 / 1485 | 26 / 24 / 18 / 26 | 7 / 49 / -1 / 22 |
| future 5 1 | 122 / 120 / 65 / 115 | 2602 / 2134 / 943 / 1910 | 29 / 34 / 43 / 34 | 16 / 13 / 5 / 11 |
| future 5 2 | 0 / 0 / 0 / 0 | 2727 / 1944 / 638 / 1673 | 30 / 31 / 29 / 29 | 61 / 54 / 19 / 36 |
| future 5 3 | 0 / 0 / 0 / 0 | 1363 / 684 / 190 / 610 | 15 / 11 / 9 / 11 | 71 / 51 / 19 / 40 |

The fewest in a run is 75. No maker passes 54 % of its book, by this count, or 55 % of the fills that rested. Before the
impact of section 2.2 of ADR 0017 a run had up to a third more fills.

The arbitrageurs, which had 41 / 12 / 40 / 41 fills and +3.29 / -2.22 / -5.70 /
-5.09 USDC together, all of `arb-relation-1`:

| actor | fills | first fill, minute | result |
|---|---:|---:|---:|
| `arb-relation-1` | 738 / 530 / 131 / 211 | 2.1 / 2.3 / 4.8 / 1.1 | 19.16 / 24.86 / 3.99 / 8.48 |
| `arb-relation-2` | 819 / 641 / 76 / 559 | 1.2 / 0.8 / 5.8 / 1.6 | 19.95 / 8.70 / 2.11 / 8.18 |
| `arb-relation-3` | 118 / 186 / 41 / 98 | 1.4 / 1.1 / 7.0 / 3.4 | 0.57 / -2.42 / -0.42 / 0.18 |
| `arb-relation-4` | 592 / 403 / 116 / 240 | 2.0 / 2.3 / 4.8 / 1.1 | -0.80 / 2.37 / 0.43 / 0.30 |
| `arb-relation-5` | 2075 / 1662 / 222 / 1563 | 1.2 / 0.8 / 4.8 / 1.3 | 33.38 / 16.35 / 3.45 / 10.47 |
| `arb-relation-6` | 243 / 379 / 164 / 283 | 1.9 / 0.3 / 1.1 / 1.6 | 0.46 / -4.21 / -1.77 / -1.68 |
| `arb-relation-7` | 161 / 114 / 32 / 35 | 5.7 / 2.3 / 8.2 / 1.3 | 2.21 / 0.02 / -0.08 / 0.34 |
| together | | | 74.93 / 45.68 / 7.71 / 26.27 |

The result of an arbitrageur is at the mark when the run ends, with its position open, and that
is most of it. So the sign of one run is not assured, and that of one arbitrageur less. Sixteen more seeds, 7, 101, 1, 77, 2, 3, 4,
2024, 31, 90, 13, 99, 201, 202, 203 and 204, gave 30, 61, 162, 7, 32, 42, 16, 10, 103, 47, 79, -28, 13, 13, 207 and 68
USDC together: positive in 15.
The roster was chosen with the first four of the sixteen and the four of the tables; the other twelve were run once, after it.
The fewest fills of a maker in the sixteen was 85, and every arbitrageur traded in all of them.

How many of the seven had no fill yet, first version and now:

| seed | 11 | 23 | 5 | 42 | 7 | 101 | 77 | 1 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| after 5 minutes, before | 6 | 0 | 5 | 4 | 5 | 3 | 5 | 4 |
| now | 1 | 0 | 3 | 0 | 5 | 0 | 0 | 0 |
| after 10 minutes, before | 4 | 0 | 5 | 4 | 4 | 3 | 5 | 3 |
| now | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| after 20 minutes, before | 0 | 0 | 4 | 0 | 4 | 3 | 4 | 2 |
| now | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |

In two of the other twelve, 2 and 2024, the market is quiet at first: five and six of the seven wait more than 5 minutes, and one more than 10.

The market:

| | before | now |
|---|---:|---:|
| median spread, spot, bps | 1.10 | 1.00 |
| perpetual | 1.10 | 1.09 to 1.10 |
| futures | 2.06 to 2.11 | 1.30 to 1.41 |
| option above 5 USDC, % of the mark | 0.81 | 0.81 |
| volatility of the index, a year, from 1 s, % | 88 / 83 / 82 / 85 | 83 / 80 / 80 / 81 |
| from 60 s, % | 83 / 78 / 81 / 69 | 86 / 70 / 75 / 63 |
| range of the index, bps | 107 / 68 / 106 / 60 | 112 / 62 / 104 / 59 |
| variation of the volume of a minute, perpetual | 0.47 / 0.26 / 0.58 / 0.47 | 0.41 / 0.19 / 0.47 / 0.34 |
| spot | 0.47 / 0.26 / 0.44 / 0.39 | 0.70 / 0.88 / 1.15 / 0.46 |
| futures | 0.30 to 0.91 | 0.40 to 2.00 |
| lots of the nearest future between two makers, % | 17 / 15 / 20 / 20 | 11 / 11 / 23 / 13 |
| orders a second, estimate | 4,187 | 2,752 |
| inputs of the venue a second, mean | 2,079 / 1,930 / 1,794 / 1,920 | 2,159 / 2,032 / 1,811 / 1,988 |
| in the busiest second | 4,733 / 4,773 / 4,660 / 4,684 | 3,867 / 3,737 / 3,163 / 3,249 |
| in the busiest 20 ms of a second, median | 1,634 / 1,595 / 1,572 / 1,604 | 1,674 / 1,666 / 1,657 / 1,653 |
| the same, 99 of 100 seconds below | 3,601 / 3,409 / 3,398 / 3,426 | 2,659 / 2,647 / 2,639 / 2,660 |

The volatility from 60 s has 20 returns a run, so its error is about 16 %; the largest difference is 10 %.
From 1 s it is 2 %, and the index moves 2 to 6 % less: the orders of the run move it less.

The marks of a step reach everybody at once, so the busiest 20 ms of a second is what the host must
absorb. The mean load is 1 to 5 % above, and the worst bursts a quarter below.

The mark of a series outside its best bid and ask, of the series worth a tick or
more, every 2.1 s and never on the step of the marks, in the expiry with the
most of it: 0.42 / 0.11 / 0.15 / 0.21 % of the readings before, and 0.15 / 0.09 /
0.14 / 0.10 % now. Over all the expiries it is 0.07 / 0.02 / 0.03 / 0.03 % before and
0.02 / 0.01 / 0.02 / 0.01 % now. The rule of section 5 does it, and it costs no load: with the actors of
before, as a stored roster has them, the worst expiry goes from 0.42 / 0.11 / 0.15 / 0.21 % to 0.28 /
0.13 / 0.14 / 0.17 %, and the inputs a second from 2,079 / 1,930 / 1,794 / 1,920 to 2,052 / 1,931 /
1,789 / 1,890. With the new makers in an earlier form, without the rule, it was 0.47 / 0.62 / 0.16 / 0.20 %.

A run by `serve` at the highest speed and its replay, which is the work of the
verifier, on the shared Linux host of ADR 0034, whose row of the factory roster is
"before" ("now" is from before the impact of section 2.2 of ADR 0017):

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

From before the impact of section 2.2 of ADR 0017; with it the same twenty are outside 6 to 18 % of the time, and those of the
sixteen other seeds 6 to 21 %. Ten readings a second, from 1,200 s of each seed, of the five futures. "Far" is from the mark to the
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

It lost in the twelve, and it loses in the twelve with the impact of section 2.2 of ADR 0017, by about half as much:

| others' positions, USDC | lasts | result of the account, USDC |
|---:|---:|---:|
| 2,000,000 | 30 s | -71,707 / -59,444 / -71,738 |
| 8,100,000 | 30 s | -61,707 / -42,067 / -52,186 |
| 2,000,000 | 60 s | -79,839 / -69,291 / -86,748 |
| 8,100,000 | 60 s | -57,666 / -48,863 / -64,831 |

The accounts it attacks lose 4,531 to 56,134 USDC together, 11 to 22 % of their positions is closed, and none ends below zero.
A push moves the index less now, so it costs the account less and reaches fewer of the others.

With the first impact the accounts it attacks lost too, 7,640 to 103,218 USDC together, as about half of their positions is
liquidated; all of them end above their margin. An account from outside does not act at the same instants in two runs, so the figures vary: an earlier round of the twelve gave -95,724 to -181,864. The same, before that impact too, with `mark_attack --victims --follow`, seeds 11, 23
and 5: -192,250 / -182,771 / -173,220 with 2,000,000 and -156,859 / -142,334 / -143,111 with 8,100,000, where
the first version gave 1,799 to 2,082 and 4,139 to 4,244. With more at the edge, 16,000,000 and 24,000,000 USDC, for 30 and for 60 s in two seeds, the account
lost in the eight, 3,235 to 39,145 USDC. Against the actors of 1.2.122 it won in the eight with the first impact, 16,700 to 147,543,
and in five with the present one, 1,200 to 11,957. The gain grows with the amount and the cost does not, so there is one
that pays.

What it costs to keep a book empty for 60 s as far as 90 basis points from the mark, in USDC (`mark_attack --way drain`,
seeds 11, 23 and 5; the first version in 11 and 23, and the fourth future of 1.2.119 too):

| book | makers of 1.2.119 | first version | build |
|---|---:|---:|---:|
| first future | -29,463 / -19,562 / -25,219 | -2,269 / -1,446 | -93,978 / -51,698 / -73,382 |
| fourth future | -29,694 / -18,784 | -1,897 / -929 | -94,379 / -52,751 / -74,753 |
| perpetual | -538,379 / -488,577 / -553,970 | -213,839 / -205,133 | -224,360 / -144,823 / -192,447 |
| spot | -6,143 / -9,198 / -6,768 | -12,907 / -14,496 | -17,565 / -19,648 / -16,553 |

The build is with the impact of section 2.2 of ADR 0017, the other two with the first one. With the first one it was -19,716 to
-38,050 in the futures and -775,272 to -858,541 in the perpetual, where the push itself moved the index against who kept it up.

The accounts at the edge of their margin are only in the probe. A lockstep run refuses external
accounts, and for the runs with them that check was taken out of the build that measured them.

## What it costs

- **The middle of a book is further from its mark.** That is the opportunity,
  and it is not free. The mark of a future was outside its best bid and ask in 0
  to 11 % of the readings, and is now in 6 to 18 % of them, and up to 21 % in other seeds (above); spot, whose mark is
  the index, goes from 36 to 94 % to 79 to 89 %. The mark of the nearest future was at most about 5 basis
  points from the index with its carry for 99 % of the time, and is now up to
  9.1.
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
