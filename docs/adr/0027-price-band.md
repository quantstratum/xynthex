# ADR 0027: a price band around the mark

Status: accepted (QA 44, bug N18); extended to options by QA N32 (the
addendum at the end).

## Context

- QA 44 (live 1.2.7, run `235bd325`): `XYZ-PERP` printed one trade at
  900.00 with the mark at about 1,038 (13 % under it). A tester's buy of
  1 lot rested at 900.00 GTC and filled; the 1 minute candle had low
  900.00 and closed at 1,037.90, and a mark trigger at or below 900 did
  not fire (the mark did not move). Any last price trigger would have
  fired on that print, and one print distorts every average.
- A market order is an IOC limit at the best opposite price plus (buy) or
  minus (sell) the instrument's collar, read when the order is applied
  (`exchange::collar_limit`, CORE 8.3). The collar of the `serve` presets
  is 1,000 ticks (10.00 USDC, about 1 % of the price). It is measured
  from the best opposite price, never from the mark.
- The perpetual's depth is the linear maker's ladder: ten levels a side,
  ten ticks apart, 10 lots each (`MarketProfile::LIQUID`), about 100 lots
  within 1.00 USDC of the mark. The makers refill a side only on a mark,
  2 ms after it, once a second (`LIBRARY_DECISION_OFFSET`, rfull.rs).
  Between two marks, a side that sweeps emptied (a large external market
  order, several noise orders, a liquidation) holds only what rests
  behind the ladder: on QA 44's book, the tester's 900.00 bid. This is
  not rare: a run of the `seconds` preset as `serve` builds it (seed 7,
  1,200 s, `MarketProfile::LIQUID`, no external order) leaves the
  perpetual with no bid at all after 7,780 inputs, in an episode about
  every 20 s (13 in the first 300 s), each until the next mark's refill,
  while the maker's position stays within a few hundred lots of its
  10,000 limit. With no other bid, the noise sells in those windows are
  rejected `NoOppositePrice`; with a far bid resting, they print at it.
- Root cause. Nothing anchors an aggressive order to the mark. Once the
  ladder is swept, the best bid is the far resting buy, so the collar of
  the next market sell (a noise trader's, about two a second on the
  perpetual; or anyone's) is 10.00 under 900.00 and the sell trades at
  900.00. A marketable limit sell priced at or under 900.00, or a replace
  moved there, prints there too. `crates/xynthex-core/tests/venue.rs`
  `a_market_sell_in_a_swept_book_cannot_print_far_from_the_mark`
  reproduces it on the real venue (gate, published marks): with the
  mark at about 100, a maker bid at 99.90 swept by one market sell and a
  buy resting at 87.00, the next market sell is accepted with the collar
  limit 77.00 and prints 1 lot at 87.00 on 1.2.7 (`81ac7995`). The
  router tests `a_market_sell_into_a_lone_far_bid_prints_there_without_the_band_only`
  and `a_replace_beyond_the_band_is_rejected` show the same print with
  no band.
- Real venues bound aggressive orders by a band around a reference
  price: Binance futures (`PERCENT_PRICE` around the mark, market orders
  expire beyond it), Bybit and OKX (a price limit band, orders priced
  beyond it rejected), CME (price banding and dynamic circuit breakers).

## Decision

1. **The band.** On a linear book (spot, a future, the perpetual) with a
   published mark, the band of an order is `[low, high]` with
   `low = ceil(mark * (1 - 5 %) / tick)` (at least 1) and
   `high = floor(mark * (1 + 5 %) / tick)`: both rounded inwards to the
   tick grid. 5 % is `exchange::PRICE_BAND`, one venue constant.
   - 5 % is five times the collar and about 25 times the depth of a
     maker's ladder, so no order of the makers, the noise traders or the
     arbitrageurs in a normal book reaches it; it is the
     `liq.max_slippage` of the R-M3 liquidation variants, whose plan
     limits are `mark * (1 -/+ 5 %)` and so sit on the band's edge, not
     beyond it; and it is the common band of the venues above. QA 44's
     print was 13 % away.
   - A venue constant, not a field of the instrument definition: the
     listing's terms are recorded in every `Listed` output and the
     manifest (`stable.rs` `listing`), so a per instrument field would
     change the bytes of every run for one value. A later per
     instrument band can take a new listing block version.
   - The mark is the venue's last published mark of the instrument
     (`Venue::marks`, the index for the spot book), the same value the
     collateral views read. An instrument with no mark yet has no band.
   - Options are not banded here (until QA N32, addendum below): their marks move by tens of percent in
     a step and a deep out of the money option's mark is a few ticks, so a
     percentage band would refuse the options makers' floor quotes. Their
     leaves keep the band they have (`LeafRefusal::PriceBand`).
2. **Where.** The gate computes the band of the input's instrument in
   `LedgeredExchange::apply_admitted_from`, like the reduce only
   position (ADR 0023), and the order flow reads it through
   `Admission::price_band` (default `None`, so an exchange without marks
   and every router test keep their behaviour). Every order of the run
   goes through that call: external orders, agents' orders, liquidation
   orders (sub-step 2.9) and trigger children. The band is never
   recorded or checkpointed: it is derived per input from the marks,
   which are.
3. **The rule** (`exchange.rs` admission, before the admission hook, so a
   refused order reserves nothing):
   - A buy priced above `high` or a sell priced below `low` is beyond the
     band. Only the side that takes liquidity is banded: a buy far under
     the mark or a sell far over it rests as before.
   - A resting order (GTC) beyond the band is rejected `PriceBand`.
   - A market order (its collar limit), an IOC or a FOK beyond it is
     clipped to the band's edge and keeps its time in force: it trades
     only inside the band, and the unfilled remainder of an order the
     band clipped is cancelled `PriceBand` (in place of `IocRemainder`).
     If the clipped limit no longer reaches the best opposite price, the
     order is rejected `PriceBand` with no book call; a FOK the band
     leaves short is rejected `PriceBand` in place of the book's
     `InsufficientLiquidity`. The `Accepted` limit is the clipped one.
   - A replace that moves a resting order to a new price beyond the band
     is rejected `PriceBand` and the order stays as it was; at its own
     price it may still be resized.
   - So every trade of a linear book prints inside the band of its taker
     at the input that made it: a taker's limit is inside it and fills
     are at or better than the limit. A resting order that the mark has
     since left behind (a bid above a fallen mark's `high`) can still be
     hit, at a price better than the band for the taker; that is the
     maker's price, as on the venues above.
4. **Reasons.** `RejectReason::PriceBand`, `ReplaceReject::PriceBand` and
   `CancelReason::PriceBand`, appended to the core enums (stable tags 15,
   11 and 11). On the edges the rejects take the existing S1 name
   `PriceBand` (number 13, already the option leaves' band), so FIX
   `OrdRejReason` and SBE `reason` add nothing. The cancel reason is new
   on every edge: WS `cancelReason` `priceBand`, FIX `Text (58)`
   `PriceBand`, SBE `cancelReason` 12 (after `Expired`, 11). The REST
   docs, the OpenAPI descriptions, gateway.md 12.1 and 13.1 and
   core-sequencer 8.3 say so.
5. **Determinism.** The band is integer ticks from `Decimal` marks with
   fixed rounding; no float, no hashed container. A run's record replays
   to the same outputs. A record made before this change that holds an
   order beyond the band replays differently under the new core, as any
   core change does (the fingerprint's source trees differ; `verify
   --allow-core-drift`).

## Goldens

Every golden that moved keeps its input hash; only output hashes and
the state fixture change. Equal inputs mean every agent sent the same
orders at the same instants, so no fill an agent reacts to changed.

- **R-M2 run goldens** (`xynthex-scenarios/tests/goldens.rs`: seeds 7
  and 8, without the arbitrageur, tiny with its paced and lagging
  variants, tiny on the spot book; the tiny output hash is repeated in
  `xynthex-cli/tests/replay_cmd.rs` and `resim.rs`; and the seed 7 tape
  hash of `xynthex-scenarios/tests/rm2.rs`, whose output count, 66,822,
  is unchanged). The R-M2 noise
  trader sends IOC orders on the future priced about 10 % through the
  mark (for instance a sell at 89.50 or a buy at 110.23 against a mark
  near 100), and the arbitrageur one. Those limits are beyond the band,
  so they are clipped: the `Accepted` limit becomes the band's edge
  (95.01, 105.00) and, when the clipped order does not fill entirely, the
  remainder is cancelled `PriceBand` instead of `IocRemainder`. On tiny,
  56 output lines differ from 1.2.7, all on the future: 37 `Accepted`
  limits and 19 `Done` reasons. No trade, fill, position or balance
  differs, because the book held nothing beyond the band to trade with.
- **RL parity** (`xynthex-rl-py/tests/fixtures/parity.json`): the same
  R-M2 short population over ten lockstep steps; the output hash moves
  for the same reason, the input hash and the refused steps are equal.
- **Grid checkpoint fixture**
  (`xynthex-core/tests/fixtures/checkpoint-v1-grid.xc`): its run rested a
  bid on the perpetual at 9,000.00 with the mark near 1,000, which the
  band now refuses; the bid is moved to 990.00 (it still rests, the book
  has no ask) and the fixture is re-recorded from the new state
  (`the_writer_gives_the_grid_fixture_bytes`). The checkpoint format did
  not change, only the state it holds; the decode and restore test of
  the fixture passes on the new bytes.

Tests that used prices far from the mark only for convenience moved
their prices inside the band, with what they check unchanged: the dust
close, post only and reduce only tests of `venue.rs` (90.00 to 96.00
with the mark at 100), the earmark recovery test (the index moves to 320
before the bid at 330), the gateway session tests (10.00 to 100.00) and
the relation arbitrageur's roll test (its maker quotes each book once,
so the fundamental moves 3 % instead of 10 % and the replacements are
leaned 3 % above the mark instead of 10 %; otherwise the quotes the move
left behind are beyond the band and the agent's sells into them are
refused, as they now should be). Two admission tests check the scenario
margin rule at 85 and 200 against a mark of 100, beyond the band on
purpose; they build their gate with `Gate::without_price_band`, a test
only constructor that no run uses.

## Consequences

- No print more than 5 % from the mark on linear books, whoever sends
  the order. A last price trigger cannot fire on a sweep into a far bid,
  and the candle and every average built from trades stay within the
  band.
- An order a user sends far through the market is refused or clipped
  instead of trading: the reject and the cancel name the reason.
- The makers still refill a swept side only on the next mark; within that
  second a market order that cannot trade inside the band is rejected
  `PriceBand` rather than reaching the far orders. Refilling faster is a
  separate change to the makers, not needed for the fix.

## Addendum: the maker roster (after 1.2.12)

The limitation above no longer holds for the `serve` presets `seconds`
and `short`. Their profile is now `MarketProfile::LAYERED`: beside the
maker the context describes (ten levels of 10 lots on the perpetual),
each linear book has a roster of further makers, each its own bot and
account with its own ladder, sizes, half spread, skew and inventory limit
(`rfull.rs`, `MarketProfile::LAYERED`; `docs/design/scenarios.md`, maker
roster). On the perpetual seven makers rest about 4,050 lots a side
between 0.5 bp and 2.2 % from the mark, all inside the band, and every
maker requotes the levels a fill emptied 5 to 250 ms after the fill
instead of at the next mark.

Measured on the `seconds` preset as `serve` builds it (seed 7, 300 s, no
external order; `market_probe --depth 1`, sampled every 20 s): with one
maker a book the perpetual rested 0 to 76 lots a side at the samples and
a side was empty after some input in every one of the fifteen intervals;
with the roster it rested 4,043 to 4,055 lots a side at the samples and
never fewer than 4,021 after any input from the first sample on. That
was with B4's noise traders; with the taker population the same release
gives the presets (`TakerProfile::live`) it rests 4,047 to 4,061 lots a
side at the samples and never fewer than 4,025. A market buy of 150 lots sent half a second after a mark
fills whole and leaves over 3,700 lots on the side it took, which is back
within 30 lots of its depth 300 ms later
(`xynthex-scenarios/tests/maker_roster.rs`); with one maker a book the
same order fills at most the ladder's 100 lots and the side stays empty
until the next mark.

The band itself is unchanged. It still decides what a sweep larger than
the whole resting side may do (nothing rests beyond 2.2 % from the mark
except users' own far orders), and it bounds a roster: a profile whose
maker would rest a level beyond the band at the nominal price is refused
(`MarketProfile::validate`), since no order could take that depth. The
library scenarios, B4, R-M3 and the continuous preset keep one maker a
book and the refill at the mark; `LIBRARY_DECISION_OFFSET` still describes
them.

## Addendum: options (QA N32)

An option had no band, and that left the largest prices of the venue open
to abuse. A call worth nothing could be bought back at 7,825.73, the ask of
a second account of the same user: the first account ended far below zero
and the insurance fund paid the second. The margin side of the fix is
`xynthex-m2/4` (`docs/design/economics.md` 11.2); this is the price side.

- **The band.** An option with a published mark has the band
  `[mark - w, mark + w]`, with `w` 5 % of the index or 10 % of the mark,
  whichever is more, rounded inwards to its tick grid
  (`PriceBand::around_option`). `low` is at least one tick, so a sell of an
  option marked near 0 is never beyond it. The mark can be 0: a buy then goes up to 5 % of the index. A share of the index and not of
  the mark alone, for the reason point 1 gave: an out of the money mark is a
  few ticks. The 10 % of the mark is for options worth more than half the
  index: the options makers quote a share of the mark on each side (5 % in
  the library's and B4's profile, 2 % in `serve`'s), and a put struck at
  twice the index had its honest quotes beyond a band of 5 % of the index.
- **The rule** is point 3's, unchanged: only the side that takes liquidity
  is banded, a GTC order or a replace beyond it is rejected `PriceBand`, a
  market order, an IOC or a FOK is clipped. The band an option leaf already
  had (`LeafRefusal::PriceBand`) stays, after this one.
- **Liquidation orders** on options are exempt. Their limits come from the
  plan (`liq.max_slippage`), and a refusal would leave the account open.
- **Not gated by a rule or a version**, as the linear band is not: a record
  that holds an option order beyond the band replays differently under the
  new core (`verify --allow-core-drift`).
- **Who reaches it.** On the `seconds` preset as `serve` builds it (seed 7,
  180 s, 940,116 outputs) nobody: every output line is equal to 1.2.25's
  under `xynthex-m2/3`, the same under `xynthex-m2/4`, and no line names
  `PriceBand`. In R-M2 only the parity arbitrageur's option legs do, whose
  protective IOC limits are about 10.00 through the mark.

**Goldens moved by it.** All but the runs with a crash (R-M3, jump crash)
keep their input hash.

- The R-M2 run goldens named above (with the tiny hash repeated in
  `xynthex-cli`; the RL parity episode does not move): the `Accepted`
  limit of those arbitrageur legs is now the band's edge (for instance 5.13 in place of
  10.14). On tiny 1 output line of 6,708 differs, on seed 7 13 of 66,821,
  all `Accepted` limits. No trade, fill, position or balance differs.
- The three R-M3 liquidation variants (`xynthex-cli/tests/rm3.rs`), whose
  index falls 21 % in one step (1,031.93 to 816.56). Two milliseconds
  later the options maker, which has not yet seen the new marks, still
  offers a put at 0.02 that is now worth 156.33. Five of its orders and
  replaces at that instant are beyond the band and are refused; before,
  the noise traders and the arbitrageurs could take them. The first
  variant prints 1,929 trades in place of 1,933, so later order ids, and
  with them the input hash, move. The draw on the fund (5,879.833767 USDC,
  and the whole 1 USDC of the second variant) and every outcome the tests
  check are equal.
- The jump crash goldens (`xynthex-scenarios/tests/library.rs`, exogenous
  and with feedback), for the same reason: the index falls from 1,000.66
  to 779.47 in one step and two stale quotes of the options maker (four
  orders and replaces with feedback) are refused at that instant. The
  occurrence conditions hold as before. The options
  environment's jump crash episode (`xynthex-rl/tests/options_env.rs`)
  moves with it. The registry entries of the scenario are reproduced
  by the binary of their own commit and do not change.
- The venue test `a_whole_run_settles_and_is_deterministic` bought options
  at 5.00 and 5.20 with marks near 0; the prices are now 4.60 and 4.80,
  and its hash moves with them (its 2,774 outputs do not).
- The grid checkpoint fixture: its run traded a call at 500.00 with the
  mark at 30.00; it now trades at 30.00. The fixture is re-recorded from
  the new state; the format did not change.
