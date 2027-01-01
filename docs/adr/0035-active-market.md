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

| book | levels x step | first size, growth | half spread, bps | skew, bps | limit, lots | requote, bps | refill |
|---|---|---|---:|---:|---:|---:|---:|
| spot | 3 x 6 | 40, 0 | 0.5 | 6 | 600 | 0 | 5 ms |
| | 7 x 12 | 300, 75 | 0.6 | 20 | 15,000 | 0.25 | 25 ms |
| | 12 x 80 | 700, 580 | 0.7 | 60 | 60,000 | 0.3 | 100 ms |
| each future | 3 x 6 | 10, 0 | 0.7 | 8 | 200 | 0.3 | 10 ms |
| | 8 x 15 | 120, 45 | 0.75 | 24 | 6,000 | 0.35 | 40 ms |
| | 8 x 80 | 300, 270 | 0.9 | 45 | 15,000 | 0.4 | 150 ms |
| perpetual | 3 x 6 | 1, 0 | 0.5 | 6 | 60 | 0 | 5 ms |
| | 8 x 6 | 4, 0 | 0.6 | 12 | 1,500 | 0 | 10 ms |
| | 10 x 10 | 6, 1 | 0.7 | 30 | 6,000 | 0.3 | 20 ms |
| | 9 x 23 | 16, 2 | 0.8 | 50 | 10,000 | 0.35 | 50 ms |
| | 10 x 50 | 32, 8 | 0.9 | 100 | 25,000 | 0.4 | 100 ms |
| | 12 x 160 | 66, 24 | 1.1 | 200 | 100,000 | 0.5 | 250 ms |

Its first level filled moves a maker by no more than its half spread, which is what
ADR 0034 asks of the desks (`skew x size <= half spread x limit`). The makers of spot
traded 3 to 6 % of its lots with each other in the four seeds, and up to 7 % in the twelve
others below.

The far makers show what they showed in an earlier version of this table, in half the
levels and a step twice as wide. Every level is an order to replace at each mark, at the
same instant as those of everybody else, and the levels behind the first ones almost never
trade one by one.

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

| actor | pair | threshold, USDC a package | package, XYZ |
|---|---|---:|---:|
| `arb-parity-1` to `3` | options of the nearest future | 0.003, 0.002, 0.002 | 0.1 |
| `arb-relation-1` | perpetual against spot | 0.08 | 1 |
| `arb-relation-2` | future against spot | 0.3 | 0.5 |
| `arb-relation-3` | future against spot | 0.8 | 1 |
| `arb-relation-4` | perpetual against spot | 0.1 | 1 |

They scan every 20 ms to 1 s. Their taker fee is 0.25 basis points and not 1:
fees already differ by account since version 17 of the manifest, and a firm of
this volume has the lowest tier of a real venue. The base parity arbitrageur
(account 31), which asks for 1 XYZ of options where 0.5 rest, never traded: the
hosted market does not have it.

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
- **Manifest.** A run with a weight above zero, with a maker that requotes by the
  rule of section 5, or with the rule of section 6, writes version 24: the version and the
  bytes of the same run without them, then the weights, for each maker of several books whether it
  has the rule of section 5, and the half life and the two limits of section 6. Without any, every run writes what it wrote. The reserve accounts of version 23 go around it.
  An earlier run, of versions 21 and 22 too, replays from its own and keeps its rule.
- **Stored rosters.** A deployment with one keeps its actors and every parameter
  of them; a maker without `fairWeight` has 0. Four things of the build are not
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
| spot base | 1075 / 920 / 301 / 752 | 3578 / 2618 / 979 / 2306 | 7 / 7 / 8 / 7 | 82 / 47 / 8 / 46 |
| spot 1 | 40921 / 25577 / 9629 / 24366 | 23233 / 16463 / 6389 / 14577 | 45 / 47 / 51 / 47 | 15 / 12 / 3 / 9 |
| spot 2 | 156 / 3 / 445 / 283 | 15161 / 9578 / 3094 / 8968 | 29 / 27 / 25 / 29 | 82 / 53 / 12 / 45 |
| spot 3 | 0 / 0 / 0 / 0 | 9979 / 6348 / 1980 / 5317 | 19 / 18 / 16 / 17 | 137 / 110 / 29 / 26 |
| perpetual base | 3606 / 1978 / 695 / 1910 | 341 / 320 / 140 / 230 | 1 / 1 / 1 / 1 | 280 / 553 / 32 / 208 |
| perpetual 1 | 59914 / 35882 / 12902 / 34523 | 22419 / 14798 / 5141 / 13165 | 46 / 47 / 48 / 47 | 3292 / 2140 / 728 / 1882 |
| perpetual 2 | 124 / 32 / 33 / 42 | 16871 / 10814 / 3736 / 9486 | 35 / 34 / 35 / 34 | 4939 / 3224 / 1217 / 2541 |
| perpetual 3 | 38 / 7 / 3 / 6 | 6382 / 3990 / 1201 / 3612 | 13 / 13 / 11 / 13 | 2665 / 1871 / 848 / 1360 |
| perpetual 4 | 1 / 0 / 0 / 0 | 1988 / 1132 / 373 / 1058 | 4 / 4 / 3 / 4 | 1312 / 997 / 585 / 571 |
| perpetual 5 | 0 / 0 / 0 / 0 | 445 / 320 / 84 / 320 | 1 / 1 / 1 / 1 | 512 / 389 / 456 / 131 |
| perpetual 6 | 0 / 0 / 0 / 0 | 322 / 154 / 108 / 204 | 1 / 0 / 1 / 1 | 680 / 308 / 368 / -2 |
| future 1 base | 9099 / 5339 / 1831 / 5277 | 2868 / 2059 / 460 / 1649 | 27 / 30 / 21 / 27 | 39 / 60 / 12 / 0 |
| future 1 1 | 206 / 128 / 67 / 105 | 2517 / 704 / 871 / 1671 | 24 / 10 / 40 / 27 | 17 / 3 / 5 / 5 |
| future 1 2 | 0 / 0 / 0 / 0 | 3922 / 3167 / 621 / 2017 | 37 / 45 / 29 / 33 | 100 / 36 / 18 / 2 |
| future 1 3 | 0 / 0 / 0 / 0 | 1300 / 1040 / 220 / 808 | 12 / 15 / 10 / 13 | 112 / 21 / 18 / -19 |
| future 2 base | 9139 / 5497 / 1796 / 5341 | 2318 / 1758 / 421 / 1439 | 23 / 25 / 20 / 24 | 16 / -6 / 0 / -7 |
| future 2 1 | 121 / 116 / 36 / 78 | 3523 / 2170 / 871 / 1976 | 34 / 31 / 42 / 33 | 14 / 9 / 7 / 8 |
| future 2 2 | 1 / 0 / 0 / 0 | 3279 / 2097 / 575 / 1900 | 32 / 30 / 27 / 31 | -1 / 2 / 28 / 2 |
| future 2 3 | 0 / 0 / 0 / 0 | 1169 / 922 / 225 / 758 | 11 / 13 / 11 / 12 | -23 / -9 / 32 / -2 |
| future 3 base | 9238 / 5367 / 1867 / 5319 | 2719 / 1718 / 541 / 1790 | 26 / 26 / 23 / 29 | 16 / 39 / 10 / -47 |
| future 3 1 | 141 / 106 / 51 / 103 | 2976 / 2068 / 942 / 1769 | 28 / 31 / 40 / 29 | 9 / 4 / -5 / 10 |
| future 3 2 | 0 / 0 / 0 / 0 | 3403 / 1967 / 675 / 1890 | 32 / 30 / 29 / 31 | -20 / -30 / -81 / 44 |
| future 3 3 | 0 / 0 / 0 / 0 | 1443 / 914 / 173 / 745 | 14 / 14 / 7 / 12 | -55 / -64 / -105 / 62 |
| future 4 base | 9366 / 5383 / 1903 / 5146 | 2910 / 2031 / 458 / 1681 | 27 / 30 / 20 / 29 | -24 / -2 / 9 / 11 |
| future 4 1 | 180 / 102 / 66 / 88 | 2846 / 1249 / 948 / 1315 | 26 / 18 / 42 / 22 | 8 / 5 / 6 / 6 |
| future 4 2 | 0 / 0 / 0 / 0 | 3697 / 2494 / 629 / 2217 | 34 / 37 / 28 / 38 | -14 / 6 / 18 / 8 |
| future 4 3 | 0 / 0 / 0 / 0 | 1447 / 1015 / 223 / 665 | 13 / 15 / 10 / 11 | -42 / 16 / 19 / -5 |
| future 5 base | 9266 / 5404 / 1925 / 5351 | 2847 / 1974 / 468 / 1850 | 27 / 29 / 21 / 30 | 9 / -38 / 2 / 8 |
| future 5 1 | 122 / 120 / 65 / 115 | 2902 / 1739 / 931 / 1022 | 27 / 25 / 41 / 16 | 21 / 12 / 6 / 7 |
| future 5 2 | 0 / 0 / 0 / 0 | 3560 / 2226 / 662 / 2555 | 33 / 32 / 29 / 41 | 102 / 65 / 20 / 59 |
| future 5 3 | 0 / 0 / 0 / 0 | 1396 / 936 / 204 / 841 | 13 / 14 / 9 / 13 | 135 / 68 / 20 / 55 |

The fewest in a run is 84. No maker passes 51 % of its book, by this count, or 52 % of the fills that rested.

The arbitrageurs, which had 41 / 12 / 40 / 41 fills and +3.29 / -2.22 / -5.70 /
-5.09 USDC together, all of `arb-relation-1`:

| actor | fills | result |
|---|---:|---:|
| `arb-parity-1` | 39 / 49 / 0 / 38 | 0.10 / 0.01 / 0.00 / 0.05 |
| `arb-parity-2` | 2 / 3 / 0 / 2 | -0.01 / 0.00 / 0.00 / -0.01 |
| `arb-parity-3` | 6 / 9 / 0 / 9 | 0.01 / 0.01 / 0.00 / 0.02 |
| `arb-relation-1` | 776 / 584 / 174 / 343 | 22.35 / 28.02 / 10.03 / 14.76 |
| `arb-relation-2` | 1304 / 1261 / 15 / 996 | 24.59 / 77.88 / 0.73 / 45.67 |
| `arb-relation-3` | 61 / 208 / 0 / 22 | 1.54 / 13.96 / 0.00 / 0.50 |
| `arb-relation-4` | 387 / 293 / 122 / 172 | 7.54 / 8.14 / -0.04 / 1.13 |
| together | | 56.12 / 128.03 / 10.72 / 62.12 |

The result of an arbitrageur is at the mark when the run ends, with its position open, and that
is most of it. So the sign of one run is not assured. Twelve more seeds, which no choice of section 6 looked
at, 7, 101, 1, 2, 3, 4, 77, 2024, 31, 90, 13 and 99, gave 24, 38, 228, 37, 28, 14, 12, 20, 312, 88, 47 and
21 USDC together: positive in all. The fewest fills of a maker in them was 97. Not every arbitrageur
traded in each: the three of parity had none in 7, 101, 2, 77 and 2024, and only two fills between them in
1 and 4, and the second of cash and carry none in 7 and 77.

The market:

| | before | now |
|---|---:|---:|
| median spread, spot, bps | 1.10 | 1.00 |
| perpetual | 1.10 | 1.09 to 1.10 |
| futures | 2.06 to 2.11 | 1.29 to 1.40 |
| option above 5 USDC, % of the mark | 0.81 | 0.81 |
| volatility of the index, a year, from 1 s, % | 88 / 83 / 82 / 85 | 90 / 85 / 82 / 86 |
| from 60 s, % | 83 / 78 / 81 / 69 | 91 / 79 / 78 / 73 |
| range of the index, bps | 107 / 68 / 106 / 60 | 107 / 71 / 103 / 62 |
| variation of the volume of a minute, perpetual | 0.47 / 0.26 / 0.58 / 0.47 | 0.46 / 0.24 / 0.57 / 0.36 |
| spot | 0.47 / 0.26 / 0.44 / 0.39 | 0.63 / 0.64 / 1.19 / 0.46 |
| futures | 0.30 to 0.91 | 0.48 to 2.17 |
| lots of the nearest future between two makers, % | 17 / 15 / 20 / 20 | 14 / 13 / 23 / 16 |
| orders a second, estimate | 4,187 | 2,718 |
| inputs of the venue a second, mean | 2,079 / 1,930 / 1,794 / 1,920 | 2,242 / 2,049 / 1,807 / 1,987 |
| in the busiest second | 4,733 / 4,773 / 4,660 / 4,684 | 3,778 / 3,384 / 3,175 / 3,260 |
| in the busiest 20 ms of a second, median | 1,634 / 1,595 / 1,572 / 1,604 | 1,681 / 1,662 / 1,636 / 1,651 |
| the same, 99 of 100 seconds below | 3,601 / 3,409 / 3,398 / 3,426 | 2,632 / 2,642 / 2,630 / 2,639 |

The volatility from 60 s has 20 returns a run, so its error is about 16 %; the largest difference is 10 %.
From 1 s it is 2 %.

The marks of a step reach everybody at once, so the busiest 20 ms of a second is what the host must
absorb. The mean load is 1 to 8 % above, and the worst bursts a quarter below.

The mark of a series outside its best bid and ask, of the series worth a tick or
more, every 2.1 s and never on the step of the marks, in the expiry with the
most of it: 0.42 / 0.11 / 0.15 / 0.21 % of the readings before, and 0.23 / 0.16 /
0.15 / 0.18 % now. Over all the expiries it is 0.07 / 0.02 / 0.03 / 0.03 % before and
0.03 / 0.02 / 0.02 / 0.02 % now. The rule of section 5 does it, and it costs no load: with the actors of
before, as a stored roster has them, the worst expiry goes from 0.42 / 0.11 / 0.15 / 0.21 % to 0.28 /
0.13 / 0.14 / 0.17 %, and the inputs a second from 2,079 / 1,930 / 1,794 / 1,920 to 2,052 / 1,931 /
1,789 / 1,890. With the new makers in an earlier form, without the rule, it was 0.47 / 0.62 / 0.16 / 0.20 %.

A run by `serve` at the highest speed and its replay, which is the work of the
verifier, on the shared Linux host of ADR 0034, whose row of the factory roster is
"before":

| seed | | run, wall | run, peak | replay, peak | replay, wall | folder |
|---|---|---:|---:|---:|---:|---:|
| 42 | before | 295 s | 486 MB | 443 MB | 132 s | 671 MB |
| 42 | now | 206 s | 609 MB | 654 MB | 94 s | 690 MB |
| 11 | before | 250 s | 537 MB | 493 MB | 131 s | 774 MB |
| 11 | now | 173 s | 702 MB | 766 MB | 63 s | 820 MB |

The estimate of orders falls and the cost rises: the estimate counts levels, and
there are fewer, but the makers now trade, and a fill is an order more. A run is
5.8 times faster than the clock. The times vary with what else the host does, and those of "now" have the
faster core of 1.2.118, which those of "before" do not: with 1.2.117 they were 248 and 262 s.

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
| 11 | 1 | 45 | 1.0 / 3.6 / 6.1 | 1 / 6 / 278 | 61 | 14 | 0.2 / 1.3 / 3.4 | 1 / 5 / 29 | 52 |
| 11 | 2 | 49 | 0.6 / 3.1 / 5.8 | 1 / 8 / 125 | 37 | 7 | 0.1 / 0.5 / 0.9 | 1 / 3 / 11 | 35 |
| 11 | 3 | 45 | 1.2 / 2.3 / 4.4 | 0 / 4 / 262 | 51 | 12 | 0.2 / 0.7 / 3.8 | 1 / 3 / 19 | 29 |
| 11 | 4 | 84 | 0.8 / 3.4 / 6.3 | 1 / 14 / 268 | 52 | 16 | 0.4 / 2.0 / 4.6 | 1 / 4 / 47 | 40 |
| 11 | 5 | 73 | 1.2 / 4.0 / 8.1 | 1 / 75 / 372 | 47 | 17 | 0.3 / 1.6 / 5.1 | 1 / 5 / 43 | 52 |
| 23 | 1 | 74 | 2.0 / 4.2 / 7.9 | 1 / 47 / 314 | 59 | 16 | 0.2 / 1.3 / 4.0 | 1 / 10 / 33 | 74 |
| 23 | 2 | 57 | 0.8 / 2.4 / 5.3 | 1 / 4 / 172 | 57 | 12 | 0.3 / 1.2 / 4.4 | 1 / 4 / 31 | 48 |
| 23 | 3 | 66 | 1.1 / 4.1 / 6.5 | 1 / 8 / 282 | 56 | 10 | 0.2 / 0.7 / 2.1 | 1 / 4 / 23 | 39 |
| 23 | 4 | 73 | 0.6 / 1.6 / 4.7 | 1 / 15 / 350 | 87 | 18 | 0.3 / 1.5 / 4.6 | 1 / 4 / 52 | 47 |
| 23 | 5 | 79 | 0.7 / 1.4 / 3.6 | 1 / 7 / 314 | 57 | 19 | 0.3 / 1.4 / 4.4 | 1 / 3 / 60 | 51 |
| 5 | 1 | 41 | 1.0 / 2.1 / 3.5 | 1 / 14 / 424 | 100 | 7 | 0.2 / 0.3 / 0.6 | 1 / 4 / 12 | 71 |
| 5 | 2 | 3 | 0.1 / 0.4 / 0.5 | 1 / 5 / 18 | 3 | 7 | 0.1 / 0.3 / 0.6 | 1 / 4 / 7 | 68 |
| 5 | 3 | 67 | 0.6 / 1.3 / 3.1 | 1 / 32 / 292 | 89 | 12 | 0.2 / 1.2 / 3.9 | 1 / 7 / 42 | 67 |
| 5 | 4 | 8 | 0.2 / 1.0 / 1.4 | 1 / 3 / 31 | 97 | 7 | 0.1 / 0.3 / 0.9 | 1 / 3 / 9 | 61 |
| 5 | 5 | 3 | 0.2 / 0.6 / 0.7 | 1 / 7 / 14 | 3 | 7 | 0.1 / 0.2 / 0.5 | 1 / 4 / 7 | 67 |
| 42 | 1 | 65 | 0.6 / 2.1 / 3.7 | 1 / 15 / 237 | 51 | 12 | 0.2 / 0.9 / 3.7 | 1 / 6 / 19 | 45 |
| 42 | 2 | 31 | 0.3 / 1.0 / 2.4 | 1 / 3 / 175 | 15 | 11 | 0.2 / 0.7 / 2.0 | 1 / 3 / 32 | 27 |
| 42 | 3 | 40 | 0.9 / 2.9 / 4.8 | 1 / 4 / 210 | 36 | 14 | 0.2 / 2.0 / 4.3 | 1 / 4 / 39 | 42 |
| 42 | 4 | 50 | 0.3 / 0.7 / 2.2 | 1 / 10 / 97 | 10 | 12 | 0.2 / 0.6 / 2.4 | 1 / 4 / 20 | 33 |
| 42 | 5 | 71 | 1.1 / 2.8 / 4.1 | 1 / 21 / 394 | 53 | 14 | 0.2 / 1.6 / 3.9 | 1 / 6 / 48 | 47 |

The side is not always the same. In the first version one side had more than two thirds of the time in 8
of the 20, and which one changed with the future and the seed: it is the side of the last large
orders. It is so in 7 of the 20 now. Most episodes last about a second, a step of the mark. In the first
version the time was in the few that lasted minutes, up to seven; the longest is now one minute.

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

In the twelve other seeds the mark of a future is outside 7 to 30 % of the time: above 20 % in 5 of the 60,
in four of the seeds. The distance that one in ten of the readings outside passes is above 2 basis points in
6 of the 60, and 2.4 at most.

## Moving the mark on purpose

The mark decides margin and liquidations, so a mark that follows its book faster is also one that an account can move
faster. `examples/mark_attack.rs` runs the market with one more account, which has 10,000,000 USDC and
pushes the book of the nearest future for 60 s, and compares it with the same run without it. It acts once a second, 5 ms
before the mark reads the book: the instant is known to all, and the makers have no time to come back. It is the worst case.

What limited it before this change: the mark reads the middle of the book and never the last trade; a book wider than
300 basis points does not count; the average was clamped at 5 % of the index; a limit order that would take is refused beyond
5 % from the mark (ADR 0027); and the makers of the book, which have some 45,000 lots (450,000 USDC) before their limits.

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
push to 300 basis points gains about 4,000 USDC with any of the rules. It does not come from the mark but from the
liquidation: a forced order takes prices up to 5 % from the mark, so it fills at the order the account left there.
To close it, that distance would have to be smaller, or the order split. It is another change, with its own risk: a
liquidation that finds no price goes to the insurance fund.

The accounts at the edge of their margin are only in the probe. A lockstep run refuses external
accounts, and for the second table that check was taken out of the build that measured it.

## What it costs

- **The middle of a book is further from its mark.** That is the opportunity,
  and it is not free. The mark of a future was outside its best bid and ask in 0
  to 11 % of the readings, and is now in 7 to 19 % of them (above); spot, whose mark is
  the index, goes from 36 to 94 % to 84 to 89 %. The mark of the nearest future was at most about 5 basis
  points from the index with its carry for 99 % of the time, and is now up to
  14.5.
- **A mark of a future that follows its book in seconds** is easier to move by an account
  that moves the book. The two limits of section 6 keep that to what 60 s allowed, or close to it (above). In exchange, if the
  futures really traded more than 0.5 % from the index with its carry, the mark would not follow them.
- **Parity trades little.** The options follow the mark of their future. An arbitrageur of parity earns
  when the book of the future is away from that mark, which is what section 6 takes away.
- A run writes more: see the table.
- The closest maker of each book and the base makers of the perpetual and of
  the futures earn less than they did: the others have their flow.

## Tried and left

- **Calendars** (one future against another). They lost in every form: -44 to
  -55 USDC a run with a threshold of 0.1 USDC, -12 to -57 with 0.4. Both legs pay
  a spread, and what they close comes back more slowly than a run lasts. The
  build has none. The type stays in the panel for who wants it. It would need
  orders that wait in the book for one of the legs.
- **Parity on the later futures.** The options maker quotes them around the
  same surface and the large orders do not reach options: the second future
  gave 293 / 15 / 0 / 0 fills, the third 33 / 188 / 0 / 0. So the three are on the
  nearest. The gain of parity is small where it exists, -0.12 to 3.85 USDC a
  run, and the second of them is at about zero. More would need flow on one
  series and not its pair.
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
- A liquidation still takes prices up to 5 % from the mark (above).
