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
traded 2 to 4 % of its lots with each other in the four seeds, and up to 7 % in the twelve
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
| one future, drawn at each order | 30 s, 65 s, 150 s | 200 to 800, 800 to 2,500, 2,500 to 8,000 |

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

### 6. What it applies to

- `RFullConfig::hosted_market`: the `serve` presets `seconds` and `short`. The
  execution environment (ADR 0030) keeps `live_market`, with `LAYERED`, 1 basis
  point and account 31.
- **Manifest.** A run with a weight above zero, or with a maker that requotes by the
  rule of section 5, writes version 24: the version and the bytes of the same run
  without them, then the weights and, for each maker of several books, whether it has the rule.
  Without either, every run writes what it wrote. The reserve accounts of version 23 go around it.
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
| spot base | 1075 / 920 / 301 / 752 | 4435 / 2823 / 935 / 1953 | 8 / 7 / 7 / 6 | 105 / 65 / 16 / 59 |
| spot 1 | 40921 / 25577 / 9629 / 24366 | 25650 / 19322 / 6596 / 15357 | 44 / 45 / 52 / 50 | 19 / 18 / 3 / 10 |
| spot 2 | 156 / 3 / 445 / 283 | 17000 / 11243 / 3402 / 8861 | 29 / 26 / 27 / 29 | 105 / 90 / 15 / 55 |
| spot 3 | 0 / 0 / 0 / 0 | 11867 / 9081 / 1753 / 4788 | 20 / 21 / 14 / 15 | 171 / 185 / 36 / 57 |
| perpetual base | 3606 / 1978 / 695 / 1910 | 410 / 289 / 156 / 303 | 1 / 1 / 1 / 1 | 521 / 529 / 131 / 282 |
| perpetual 1 | 59914 / 35882 / 12902 / 34523 | 24246 / 16268 / 5162 / 13079 | 46 / 47 / 48 / 47 | 3534 / 2384 / 750 / 1864 |
| perpetual 2 | 124 / 32 / 33 / 42 | 18183 / 11664 / 3650 / 9405 | 34 / 34 / 34 / 34 | 5214 / 3520 / 1300 / 2528 |
| perpetual 3 | 38 / 7 / 3 / 6 | 6776 / 4381 / 1237 / 3363 | 13 / 13 / 12 / 12 | 2739 / 2045 / 905 / 1288 |
| perpetual 4 | 1 / 0 / 0 / 0 | 2320 / 1367 / 277 / 948 | 4 / 4 / 3 / 3 | 1498 / 1083 / 605 / 449 |
| perpetual 5 | 0 / 0 / 0 / 0 | 717 / 368 / 124 / 318 | 1 / 1 / 1 / 1 | 650 / 729 / 436 / 130 |
| perpetual 6 | 0 / 0 / 0 / 0 | 396 / 236 / 68 / 144 | 1 / 1 / 1 / 1 | 874 / 1065 / 267 / -152 |
| future 1 base | 9099 / 5339 / 1831 / 5277 | 2175 / 2774 / 561 / 1351 | 17 / 28 / 24 / 22 | 141 / -142 / -141 / 148 |
| future 1 1 | 206 / 128 / 67 / 105 | 2618 / 610 / 700 / 1934 | 20 / 6 / 30 / 31 | 20 / 2 / -3 / 13 |
| future 1 2 | 0 / 0 / 0 / 0 | 6135 / 4903 / 683 / 2132 | 48 / 50 / 30 / 34 | 194 / 42 / -43 / 75 |
| future 1 3 | 0 / 0 / 0 / 0 | 1928 / 1556 / 359 / 771 | 15 / 16 / 16 / 12 | 209 / 37 / -65 / 76 |
| future 2 base | 9139 / 5497 / 1796 / 5341 | 1395 / 1460 / 226 / 839 | 12 / 19 / 11 / 14 | 104 / 155 / 42 / 0 |
| future 2 1 | 121 / 116 / 36 / 78 | 4667 / 2779 / 1094 / 2578 | 41 / 36 / 52 / 43 | 26 / 21 / 9 / 11 |
| future 2 2 | 1 / 0 / 0 / 0 | 4346 / 2633 / 603 / 1846 | 38 / 34 / 29 / 31 | 107 / 126 / 43 / 7 |
| future 2 3 | 0 / 0 / 0 / 0 | 1115 / 944 / 183 / 707 | 10 / 12 / 9 / 12 | 115 / 154 / 49 / -8 |
| future 3 base | 9238 / 5367 / 1867 / 5319 | 1746 / 1739 / 731 / 1019 | 15 / 23 / 31 / 17 | 61 / 314 / -43 / 11 |
| future 3 1 | 141 / 106 / 51 / 103 | 4765 / 2475 / 311 / 2514 | 41 / 33 / 13 / 41 | 18 / 21 / -10 / 11 |
| future 3 2 | 0 / 0 / 0 / 0 | 3882 / 2380 / 912 / 1962 | 33 / 31 / 39 / 32 | 11 / 150 / -95 / 24 |
| future 3 3 | 0 / 0 / 0 / 0 | 1274 / 975 / 394 / 638 | 11 / 13 / 17 / 10 | -24 / 213 / -125 / 31 |
| future 4 base | 9366 / 5383 / 1903 / 5146 | 2574 / 1775 / 153 / 802 | 21 / 24 / 7 / 14 | -81 / 12 / -31 / -19 |
| future 4 1 | 180 / 102 / 66 / 88 | 3363 / 1424 / 1155 / 1543 | 28 / 19 / 51 / 26 | 8 / 4 / 4 / 7 |
| future 4 2 | 0 / 0 / 0 / 0 | 4837 / 3056 / 735 / 3025 | 40 / 41 / 32 / 51 | -18 / 59 / -13 / 23 |
| future 4 3 | 0 / 0 / 0 / 0 | 1407 / 1119 / 234 / 538 | 12 / 15 / 10 / 9 | -52 / 79 / -26 / 10 |
| future 5 base | 9266 / 5404 / 1925 / 5351 | 2661 / 1245 / 248 / 1614 | 22 / 17 / 11 / 26 | -40 / -39 / 21 / 82 |
| future 5 1 | 122 / 120 / 65 / 115 | 2991 / 2871 / 1121 / 1136 | 25 / 39 / 49 / 19 | 16 / 15 / 7 / 10 |
| future 5 2 | 0 / 0 / 0 / 0 | 4396 / 2346 / 698 / 2414 | 37 / 32 / 31 / 39 | 76 / 38 / 27 / 87 |
| future 5 3 | 0 / 0 / 0 / 0 | 1866 / 935 / 214 / 969 | 16 / 13 / 9 / 16 | 95 / 26 / 22 / 99 |

The fewest in a run is 68. No maker passes 52 % of its book.

The arbitrageurs, which had 41 / 12 / 40 / 41 fills and +3.29 / -2.22 / -5.70 /
-5.09 USDC together, all of `arb-relation-1`:

| actor | fills | result |
|---|---:|---:|
| `arb-parity-1` | 1498 / 1504 / 101 / 210 | 2.80 / 3.85 / 0.05 / 0.34 |
| `arb-parity-2` | 200 / 718 / 10 / 25 | 0.07 / 0.38 / -0.02 / -0.12 |
| `arb-parity-3` | 487 / 1497 / 26 / 49 | 0.27 / 1.51 / 0.02 / -0.09 |
| `arb-relation-1` | 646 / 1978 / 164 / 370 | 22.69 / 117.48 / 7.65 / 16.00 |
| `arb-relation-2` | 3163 / 3392 / 230 / 1015 | 82.72 / 172.17 / -2.84 / 31.30 |
| `arb-relation-3` | 381 / 888 / 13 / 38 | 13.57 / 64.41 / 0.38 / 0.87 |
| `arb-relation-4` | 356 / 865 / 90 / 195 | 4.95 / 17.87 / 0.27 / 0.37 |
| together | | 127.08 / 377.68 / 5.51 / 48.67 |

The result of an arbitrageur is at the mark when the run ends, with its position open, and that
is most of it. So the sign of one run is not assured. Twelve more seeds were looked at while the market
was chosen, 7, 101, 1, 2, 3, 4, 77, 2024, 31, 90, 13 and 99. With this one they gave -1, 16, 316, 35,
26, 16, 15, 4, 25, 115, 1 and -36 USDC together: positive in ten. The two losses are cash and
carry: its distance was still open, or opening, when the run ended. The fewest fills of a maker in
them was 80. All the arbitrageurs traded in all of them but in 77, where the first two of parity
and the second of cash and carry did not.

The market:

| | before | now |
|---|---:|---:|
| median spread, spot, bps | 1.10 | 1.00 |
| perpetual | 1.10 | 1.09 to 1.10 |
| futures | 2.06 to 2.11 | 1.20 to 1.50 |
| option above 5 USDC, % of the mark | 0.81 | 0.81 |
| volatility of the index, a year, from 1 s, % | 88 / 83 / 82 / 85 | 92 / 86 / 82 / 86 |
| from 60 s, % | 83 / 78 / 81 / 69 | 95 / 77 / 79 / 67 |
| range of the index, bps | 107 / 68 / 106 / 60 | 108 / 71 / 104 / 61 |
| variation of the volume of a minute, perpetual | 0.47 / 0.26 / 0.58 / 0.47 | 0.43 / 0.20 / 0.59 / 0.39 |
| spot | 0.47 / 0.26 / 0.44 / 0.39 | 0.63 / 0.76 / 1.28 / 0.52 |
| futures | 0.30 to 0.91 | 0.58 to 1.63 |
| lots of the nearest future between two makers, % | 17 / 15 / 20 / 20 | 14 / 13 / 18 / 15 |
| orders a second, estimate | 4,187 | 2,718 |
| inputs of the venue a second, mean | 2,079 / 1,930 / 1,794 / 1,920 | 2,334 / 2,164 / 1,831 / 2,044 |
| in the busiest second | 4,733 / 4,773 / 4,660 / 4,684 | 3,849 / 3,667 / 3,136 / 3,458 |
| in the busiest 20 ms of a second, median | 1,634 / 1,595 / 1,572 / 1,604 | 1,713 / 1,695 / 1,674 / 1,693 |
| the same, 99 of 100 seconds below | 3,601 / 3,409 / 3,398 / 3,426 | 2,664 / 2,642 / 2,649 / 2,649 |

The volatility from 60 s has 20 returns a run, so its error is about 16 %: seed 11 is 14 % above, and
the other three within 5 %. From 1 s the largest difference is 5 %.

The marks of a step reach everybody at once, so the busiest 20 ms of a second is what the host must
absorb. The mean load is 2 to 12 % above, and the worst bursts a quarter below.

The mark of a series outside its best bid and ask, of the series worth a tick or
more, every 2.1 s and never on the step of the marks, in the expiry with the
most of it: 0.42 / 0.11 / 0.15 / 0.21 % of the readings before, and 0.29 / 0.15 /
0.16 / 0.16 % now. Over all the expiries it is 0.07 / 0.02 / 0.03 / 0.03 % before and
0.04 / 0.02 / 0.02 / 0.02 % now. The rule of section 5 does it, and it costs no load: with the actors of
before, as a stored roster has them, the worst expiry goes from 0.42 / 0.11 / 0.15 / 0.21 % to 0.28 /
0.13 / 0.14 / 0.17 %, and the inputs a second from 2,079 / 1,930 / 1,794 / 1,920 to 2,052 / 1,931 /
1,789 / 1,890. With the new makers in an earlier form, without the rule, it was 0.47 / 0.62 / 0.16 / 0.20 %.

A run by `serve` at the highest speed and its replay, which is the work of the
verifier, on the shared Linux host of ADR 0034, whose row of the factory roster is
"before":

| seed | | run, wall | run, peak | replay, peak | replay, wall | folder |
|---|---|---:|---:|---:|---:|---:|
| 42 | before | 295 s | 486 MB | 443 MB | 132 s | 671 MB |
| 42 | now | 328 s | 616 MB | 666 MB | 135 s | 704 MB |
| 11 | before | 250 s | 537 MB | 493 MB | 131 s | 774 MB |
| 11 | now | 328 s | 731 MB | 800 MB | 117 s | 861 MB |

The estimate of orders falls and the cost rises: the estimate counts levels, and
there are fewer, but the makers now trade, and a fill is an order more. A run is
still 3.7 times faster than the clock. The times vary with what else the host does.

**The limit of orders does not bound the folder.** ADR 0034 measured at most
1.5 GB at 7,300 orders a second. With 43 more retail traders of an order every 50
ms in the five kinds of book (7,222 by the estimate), seeds 11 and 42 wrote 7.6
and 5.6 GB of tape, at 10,417 and 8,329 orders a second. It is not of this change: the
market before it, with 30 of them (7,187), wrote 6.4 and 4.7 GB. The activity of the
market multiplies the rate of every retail trader, by up to six, and the
estimate does not count it.

## What it costs

- **The middle of a book is further from its mark.** That is the opportunity,
  and it is not free. The mark of a future was outside its best bid and ask in 0
  to 11 % of the readings, and is now in 3 to 84 % of them, 30 % or more in most, when a
  large order has just left its makers with a position; spot goes from 36 to 94
  % to 78 to 96 %. The mark of the nearest future was at most about 5 basis
  points from the index with its carry for 99 % of the time, and is now up to
  16.3.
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
