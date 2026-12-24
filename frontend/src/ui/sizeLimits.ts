// The instrument's static size limits, as the venue checks them (CORE
// 8.3.5): an order or a trigger is between `minQty` and `maxQty` lots.
// Below `minQty` the one exception is the dust close: an immediate order
// (the venue takes market, IOC or FOK) on the side that reduces the
// account's position, at most its size. It never rests, so the app offers
// it at market only: a limit, a Stop or a TP/SL below the minimum is
// refused with the sentence that says so. One check for the ticket, the
// Stop form and TP/SL, with the ticket's sentences.
import type { Instrument } from '../store/market';
import { showQuantity } from '../units';

/** What the size check knows of the account: its signed position, the order's side, and whether the order is a market order. */
export interface DustContext {
  /** The account's position on the instrument, in lots, signed. */
  readonly position: bigint;
  readonly side: 'buy' | 'sell';
  /** A market order: the only dust close the app sends. */
  readonly atMarket: boolean;
}

/** True when `lots` on `side` reduces `position` and is at most its size. */
export function reducesWithin(lots: bigint, d: DustContext): boolean {
  const reduces = d.side === 'sell' ? d.position > 0n : d.position < 0n;
  const size = d.position < 0n ? -d.position : d.position;
  return reduces && lots <= size;
}

/** The sentence of a quantity outside the size limits. */
export const sizeRange = (i: Instrument): string =>
  `Quantity must be between ${showQuantity(i.minQty, i.lot)} and ${showQuantity(i.maxQty, i.lot)}`;

/**
 * Why `lots` breaks the size limits, or `null`. With `dust`, a quantity
 * below `minQty` that reduces the position (at most its size) passes at
 * market; off market it says the position closes at market only.
 */
export function sizeProblem(i: Instrument, lots: bigint, dust: DustContext | null): string | null {
  const between = sizeRange(i);
  if (lots > i.maxQty) return between;
  if (lots >= i.minQty) return null;
  if (dust === null || !reducesWithin(lots, dust)) return between;
  if (dust.atMarket) return null;
  return `Below the min order size of ${showQuantity(i.minQty, i.lot)}, the position closes at market only: use Close`;
}
