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
| | 10 x 8 | 200, 50 | 0.6 | 20 | 15,000 | 0.25 | 25 ms |
| | 24 x 40 | 800, 100 | 0.7 | 60 | 60,000 | 0.3 | 100 ms |
| each future | 3 x 6 | 10, 0 | 0.7 | 8 | 200 | 0.3 | 10 ms |
| | 12 x 10 | 80, 20 | 0.75 | 24 | 6,000 | 0.35 | 40 ms |
| | 16 x 40 | 250, 50 | 0.9 | 45 | 15,000 | 0.4 | 150 ms |
| perpetual | 3 x 6 | 1, 0 | 0.5 | 6 | 60 | 0 | 5 ms |
| | 8 x 6 | 4, 0 | 0.6 | 12 | 1,500 | 0 | 10 ms |
| | 10 x 10 | 6, 1 | 0.7 | 30 | 6,000 | 0.3 | 20 ms |
| | 14 x 15 | 10, 1 | 0.8 | 50 | 10,000 | 0.35 | 50 ms |
| | 20 x 25 | 15, 2 | 0.9 | 100 | 25,000 | 0.4 | 100 ms |
| | 24 x 80 | 30, 6 | 1.1 | 200 | 100,000 | 0.5 | 250 ms |

Its first level filled moves a maker by no more than its half spread, which is what
ADR 0034 asks of the desks (`skew x size <= half spread x limit`). The deepest of spot
is the one exception: 0.8 basis points for a half spread of 0.7. The makers of spot
traded 1 % or less of its lots with each other in the four seeds, and up to 3 % in the
eight of the check below.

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

### 5. What it applies to

- `RFullConfig::hosted_market`: the `serve` presets `seconds` and `short`. The
  execution environment (ADR 0030) keeps `live_market`, with `LAYERED`, 1 basis
  point and account 31.
- **Manifest.** A run with a weight above zero writes version 24: the version
  and the bytes of the same run without weights, then the weights. Without one,
  every run writes what it wrote. The reserve accounts of version 23 go around
  either. An earlier run replays from its own.
- **Stored rosters.** A deployment with one keeps its actors and every parameter
  of them; a maker without `fairWeight` has 0. Three things of the build are not
  in a roster and do change for it: the fee of its arbitrageurs, the size from
  which an order on spot counts for the activity, and account 31, which goes.
  With the factory roster of 1.2.115 stored, seeds 11 and 5 gave the
  arbitrageurs +1.18 and -2.42 USDC, against +3.29 and -5.70 before. It gets
  the new market with "Factory settings".
- The continuity identity is the same, so the first run continues the last one.

## Measured

Runs of 1,200 simulated seconds, seeds 11 / 23 / 5 / 42, results at the mark in
USDC with fees and without funding (`examples/actors_probe.rs`).

Fills of every linear maker, its share of its book now, and its result now:

| maker | fills before | fills now | share now, % | result now |
|---|---:|---:|---:|---:|
| spot base | 1075 / 920 / 301 / 752 | 2505 / 2140 / 702 / 1932 | 5 / 5 / 6 / 6 | 76 / 56 / 13 / 46 |
| spot 1 | 40921 / 25577 / 9629 / 24366 | 23894 / 19384 / 6119 / 15883 | 45 / 46 / 50 / 48 | 18 / 18 / 3 / 10 |
| spot 2 | 156 / 3 / 445 / 283 | 15627 / 11584 / 3525 / 9958 | 30 / 28 / 29 / 30 | 80 / 73 / 13 / 48 |
| spot 3 | 0 / 0 / 0 / 0 | 10507 / 8772 / 1787 / 5501 | 20 / 21 / 15 / 17 | 142 / 190 / 28 / 60 |
| perpetual base | 3606 / 1978 / 695 / 1910 | 363 / 307 / 147 / 279 | 1 / 1 / 1 / 1 | 261 / 469 / 163 / 139 |
| perpetual 1 | 59914 / 35882 / 12902 / 34523 | 21975 / 16261 / 5009 / 14136 | 46 / 47 / 48 / 47 | 3206 / 2384 / 729 / 2038 |
| perpetual 2 | 124 / 32 / 33 / 42 | 16306 / 11747 / 3545 / 10390 | 34 / 34 / 34 / 34 | 4648 / 3558 / 1215 / 2778 |
| perpetual 3 | 38 / 7 / 3 / 6 | 6008 / 4232 / 1185 / 3723 | 13 / 12 / 11 / 12 | 2379 / 2083 / 868 / 1312 |
| perpetual 4 | 1 / 0 / 0 / 0 | 1872 / 1343 / 325 / 1130 | 4 / 4 / 3 / 4 | 1072 / 1144 / 543 / 438 |
| perpetual 5 | 0 / 0 / 0 / 0 | 609 / 481 / 88 / 371 | 1 / 1 / 1 / 1 | 404 / 840 / 382 / 38 |
| perpetual 6 | 0 / 0 / 0 / 0 | 301 / 225 / 81 / 197 | 1 / 1 / 1 / 1 | 374 / 1148 / 311 / -188 |
| future 1 base | 9099 / 5339 / 1831 / 5277 | 1906 / 2612 / 552 / 1277 | 17 / 26 / 25 / 19 | 196 / -121 / -124 / 165 |
| future 1 1 | 206 / 128 / 67 / 105 | 2786 / 594 / 683 / 2338 | 25 / 6 / 30 / 34 | 20 / 2 / -2 / 14 |
| future 1 2 | 0 / 0 / 0 / 0 | 5044 / 5006 / 679 / 2526 | 45 / 51 / 30 / 37 | 170 / 70 / -36 / 78 |
| future 1 3 | 0 / 0 / 0 / 0 | 1394 / 1651 / 331 / 753 | 13 / 17 / 15 / 11 | 184 / 56 / -59 / 93 |
| future 2 base | 9139 / 5497 / 1796 / 5341 | 1282 / 1181 / 215 / 828 | 12 / 15 / 10 / 13 | 98 / 115 / 41 / 26 |
| future 2 1 | 121 / 116 / 36 / 78 | 4212 / 2994 / 1089 / 2940 | 41 / 38 / 53 / 44 | 23 / 17 / 9 / 14 |
| future 2 2 | 1 / 0 / 0 / 0 | 3819 / 2800 / 586 / 2151 | 37 / 36 / 28 / 33 | 82 / 71 / 40 / 27 |
| future 2 3 | 0 / 0 / 0 / 0 | 995 / 829 / 167 / 689 | 10 / 11 / 8 / 10 | 81 / 68 / 45 / 21 |
| future 3 base | 9238 / 5367 / 1867 / 5319 | 1682 / 1758 / 743 / 1372 | 16 / 23 / 32 / 20 | -16 / 302 / -57 / -4 |
| future 3 1 | 141 / 106 / 51 / 103 | 4379 / 2419 / 306 / 2350 | 42 / 32 / 13 / 34 | 15 / 17 / -10 / 10 |
| future 3 2 | 0 / 0 / 0 / 0 | 3290 / 2454 / 940 / 2404 | 32 / 32 / 41 / 35 | -15 / 114 / -90 / 34 |
| future 3 3 | 0 / 0 / 0 / 0 | 1079 / 936 / 319 / 727 | 10 / 12 / 14 / 11 | -47 / 153 / -116 / 37 |
| future 4 base | 9366 / 5383 / 1903 / 5146 | 2291 / 1530 / 180 / 764 | 21 / 21 / 8 / 12 | -54 / 39 / -30 / -33 |
| future 4 1 | 180 / 102 / 66 / 88 | 3201 / 1667 / 1158 / 2092 | 29 / 23 / 52 / 32 | 10 / 8 / 4 / 10 |
| future 4 2 | 0 / 0 / 0 / 0 | 4281 / 3111 / 705 / 3124 | 39 / 42 / 32 / 48 | 9 / 76 / -11 / 30 |
| future 4 3 | 0 / 0 / 0 / 0 | 1179 / 1095 / 179 / 536 | 11 / 15 / 8 / 8 | -24 / 85 / -18 / 15 |
| future 5 base | 9266 / 5404 / 1925 / 5351 | 2479 / 1232 / 167 / 1756 | 24 / 17 / 7 / 25 | -44 / 27 / 22 / 67 |
| future 5 1 | 122 / 120 / 65 / 115 | 2578 / 2934 / 1215 / 1323 | 25 / 40 / 54 / 19 | 16 / 17 / 8 / 9 |
| future 5 2 | 0 / 0 / 0 / 0 | 3992 / 2293 / 715 / 2783 | 38 / 31 / 32 / 40 | 92 / 60 / 22 / 82 |
| future 5 3 | 0 / 0 / 0 / 0 | 1456 / 924 / 140 / 1067 | 14 / 13 / 6 / 15 | 107 / 61 / 20 / 116 |

The fewest in a run is 81. No maker passes 54 % of its book.

The arbitrageurs, which had 41 / 12 / 40 / 41 fills and +3.29 / -2.22 / -5.70 /
-5.09 USDC together, all of `arb-relation-1`:

| actor | fills | result |
|---|---:|---:|
| `arb-parity-1` | 901 / 1506 / 74 / 304 | 2.13 / 3.41 / -0.04 / 0.37 |
| `arb-parity-2` | 102 / 638 / 6 / 27 | -0.04 / 0.28 / 0.01 / -0.02 |
| `arb-parity-3` | 235 / 1496 / 18 / 81 | 0.18 / 1.49 / 0.02 / 0.01 |
| `arb-relation-1` | 528 / 1965 / 169 / 400 | 17.88 / 118.56 / 7.21 / 15.30 |
| `arb-relation-2` | 2983 / 3360 / 183 / 1265 | 28.90 / 109.42 / -3.19 / 19.44 |
| `arb-relation-3` | 285 / 992 / 25 / 110 | 3.36 / 50.15 / 0.31 / 2.67 |
| `arb-relation-4` | 297 / 1028 / 94 / 181 | 4.15 / 23.89 / 0.03 / 1.89 |
| together | | 56.56 / 307.20 / 4.36 / 39.67 |

The design was chosen on those four seeds and on 7 and 101 (+4.89 and +23.32). On eight
that took no part in the choice, 1, 2, 3, 4, 77, 2024, 31 and 90, the
arbitrageurs made 317, 41, 25, 15, 16, 10, 160 and 138 USDC together, and the
fewest fills of a maker was 79. In those eight the parity arbitrageurs did not
all trade: the first had none in one, the second in two, the third in one.

The market:

| | before | now |
|---|---:|---:|
| median spread, spot, bps | 1.10 | 1.00 |
| perpetual | 1.10 | 1.09 to 1.10 |
| futures | 2.06 to 2.11 | 1.19 to 1.50 |
| option above 5 USDC, % of the mark | 0.81 | 0.81 |
| volatility of the index, a year, from 1 s, % | 88 / 83 / 82 / 85 | 90 / 86 / 81 / 86 |
| from 60 s, % | 83 / 78 / 81 / 69 | 85 / 77 / 78 / 63 |
| range of the index, bps | 107 / 68 / 106 / 60 | 106 / 72 / 105 / 57 |
| variation of the volume of a minute, perpetual | 0.47 / 0.26 / 0.58 / 0.47 | 0.40 / 0.20 / 0.53 / 0.58 |
| spot | 0.47 / 0.26 / 0.44 / 0.39 | 0.61 / 0.76 / 1.34 / 0.73 |
| futures | 0.30 to 0.91 | 0.70 to 1.65 |
| lots of the nearest future between two makers, % | 17 / 15 / 20 / 20 | 12 / 12 / 19 / 14 |
| orders a second, estimate | 4,187 | 2,922 |
| orders a second, mean | 2,066 / 1,917 / 1,782 / 1,907 | 2,522 / 2,397 / 1,984 / 2,281 |

The mark of a series outside its best bid and ask, of the series worth a tick or
more, every 2.1 s and never on the step of the marks, in the expiry with the
most of it: 0.42 / 0.11 / 0.15 / 0.21 % of the readings before, and 0.47 / 0.62 /
0.16 / 0.20 % now. Over all the expiries it is 0.07 / 0.02 / 0.03 / 0.03 % before and
0.13 / 0.12 / 0.02 / 0.03 % now. So two of the four seeds are the same and two are
worse, one of them clearly. The makers of the options are those there were.

A run by `serve` at the highest speed and its replay, which is the work of the
verifier, on the shared Linux host of ADR 0034, whose row of the factory roster is
"before":

| seed | | run, wall | run, peak | replay, peak | replay, wall | folder |
|---|---|---:|---:|---:|---:|---:|
| 42 | before | 295 s | 486 MB | 443 MB | 132 s | 671 MB |
| 42 | now | 350 s | 652 MB | 720 MB | 143 s | 779 MB |
| 11 | before | 250 s | 537 MB | 493 MB | 131 s | 774 MB |
| 11 | now | 368 s | 735 MB | 818 MB | 166 s | 897 MB |

The estimate of orders falls and the cost rises: the estimate counts levels, and
there are fewer, but the makers now trade, and a fill is an order more. A run is
still 3.3 times faster than the clock.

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
  to 11 % of the readings, and is now in 39 to 81 % of them in many runs, when a
  large order has just left its makers with a position; spot goes from 36 to 94
  % to 78 to 96 %. The mark of the nearest future was at most about 5 basis
  points from the index with its carry for 99 % of the time, and is now up to
  17.6. The marks of the options are not touched.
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
  nearest. The gain of parity is small where it exists, 0.01 to 3.41 USDC a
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

## Not done

- The result of an arbitrageur is at the mark when the run ends. A future
  against spot is a trade to hold to the expiry, and the position left open
  explains most of the spread between seeds.
- The profit of a single arbitrageur in one run is not assured, and should not be.
- No maker changes its parameters with what it earns.
- The estimate of orders does not count the activity of the market (above).
