// The venue's price band (ADR 0027 and its addendum) and a market order's
// collar, with the venue's rounding (crates/xynthex-core/src/exchange.rs,
// `PriceBand` and `collar_limit`). The venue's own answers for the same
// inputs are in `test/vectors/preview.json` (`bands`, `market`).

import {
  exact,
  exactAdd,
  exactCmp,
  exactInt,
  exactMul,
  exactSign,
  exactSub,
  wholeTicks,
  type Exact,
  type PublishedDecimal,
} from '../units';

/** The share of the mark (of the index, for an option) the band allows: 5 %. */
export const PRICE_BAND: Exact = exact('0.05' as PublishedDecimal);

/**
 * A market order's collar in ticks, on every instrument the live presets
 * list (`template` of crates/xynthex-scenarios/src/rfull.rs; a test keeps
 * the two equal). The wire does not carry it.
 */
export const MARKET_COLLAR = 1_000n;

/** A band in ticks: a buy may not be priced above `high`, a sell not below `low`. */
export interface PriceBand {
  readonly low: bigint;
  readonly high: bigint;
}

const ZERO = exactInt(0n);

/**
 * The band of an instrument of `kind` at `mark`: 5 % of the mark on
 * either side, and for an option the larger of 5 % of the index and 10 % of
 * the mark. Both edges are rounded inwards to the tick, the low one at
 * least 1. `null` where the venue has none (no positive mark, an option
 * without the index).
 */
export function priceBand(
  kind: string,
  mark: Exact,
  index: Exact | null,
  tick: PublishedDecimal,
): PriceBand | null {
  const step = exact(tick);
  if (exactSign(step) <= 0) return null;
  let width = exactMul(mark, PRICE_BAND);
  if (kind === 'Option') {
    if (exactSign(mark) < 0 || index === null || exactSign(index) <= 0) return null;
    const ofMark = exactMul(width, exactInt(2n));
    const ofIndex = exactMul(index, PRICE_BAND);
    width = exactCmp(ofIndex, ofMark) >= 0 ? ofIndex : ofMark;
  } else if (exactSign(mark) <= 0) {
    return null;
  }
  const under = exactSub(mark, width);
  const low = wholeTicks(exactSign(under) < 0 ? ZERO : under, step, true);
  const high = wholeTicks(exactAdd(mark, width), step, false);
  const floor = low < 1n ? 1n : low;
  return floor <= high ? { low: floor, high } : null;
}

/** The edge a taking order of `side` may not pass. */
export const bandEdge = (b: PriceBand, side: 'buy' | 'sell'): bigint =>
  side === 'buy' ? b.high : b.low;

/** True when `side` at `price` is beyond the band: only the side that takes is banded. */
export const beyondBand = (b: PriceBand, side: 'buy' | 'sell', price: bigint): boolean =>
  side === 'buy' ? price > b.high : price < b.low;

/** The limit the venue gives a market order: the best opposite price plus (buy) or minus (sell) the collar. */
export function collarLimit(best: bigint, side: 'buy' | 'sell'): bigint {
  if (side === 'buy') return best + MARKET_COLLAR;
  return best > MARKET_COLLAR ? best - MARKET_COLLAR : 1n;
}
