// One instrument's book: sides as sorted arrays patched in place (ADR 0015
// decision 2; no full re-sort per delta). Bids are best (highest) first,
// asks best (lowest) first. A level with quantity 0 is absent.

import { wholePercent, type Lots, type Ticks } from '../units';
import type { Level, Side } from '../wire/messages';

/** A level whose side the client knows (the store checks before placing). */
export type PlacedLevel = Level & { readonly side: Side };

export interface BookLevel {
  readonly price: Ticks;
  readonly qty: Lots;
}

export class Book {
  readonly bids: BookLevel[] = [];
  readonly asks: BookLevel[] = [];

  side(side: Side): BookLevel[] {
    return side === 'bid' ? this.bids : this.asks;
  }

  clear(): void {
    this.bids.length = 0;
    this.asks.length = 0;
  }

  /** Index of `price`, or the insertion point as `-(i + 1)`. */
  private static search(levels: readonly BookLevel[], price: Ticks, side: Side): number {
    let lo = 0;
    let hi = levels.length - 1;
    while (lo <= hi) {
      const mid = (lo + hi) >> 1;
      const p = (levels[mid] as BookLevel).price;
      if (p === price) return mid;
      const before = side === 'bid' ? p > price : p < price;
      if (before) lo = mid + 1;
      else hi = mid - 1;
    }
    return -(lo + 1);
  }

  /** Set a level to its resulting quantity (0 removes it): idempotent. */
  set(level: PlacedLevel): void {
    const levels = this.side(level.side);
    const i = Book.search(levels, level.price, level.side);
    if (level.qty === 0n) {
      if (i >= 0) levels.splice(i, 1);
    } else if (i >= 0) {
      levels[i] = { price: level.price, qty: level.qty };
    } else {
      levels.splice(-i - 1, 0, { price: level.price, qty: level.qty });
    }
  }
}

// ----- views of a side (XM8-02): grouping and cumulative depth -----

/**
 * Levels of one side grouped into buckets of `group` ticks: a bid at price
 * `p` goes to `floor(p / group) * group`, an ask to the ceiling, so a group
 * never shows a better price than its levels hold. `group` 1 returns the
 * levels themselves (the same objects: rows keep their memoisation).
 */
export function groupLevels(
  levels: readonly BookLevel[],
  side: Side,
  group: bigint,
  limit = Infinity,
): readonly BookLevel[] {
  if (group <= 1n) return levels;
  const out: BookLevel[] = [];
  for (const l of levels) {
    const down = (l.price / group) * group;
    const price = (side === 'bid' || down === l.price ? down : down + group) as Ticks;
    const last = out.at(-1);
    if (last?.price === price) {
      out[out.length - 1] = { price, qty: (last.qty + l.qty) as Lots };
    } else {
      if (out.length >= limit) break;
      out.push({ price, qty: l.qty });
    }
  }
  return out;
}

/** Running totals from the best level outwards (the depth chart). */
export function cumulative(levels: readonly BookLevel[]): readonly BookLevel[] {
  let total = 0n;
  return levels.map((l) => {
    total += l.qty;
    return { price: l.price, qty: total as Lots };
  });
}

/** Spread and mid of a book's best levels, in ticks; the mid in half ticks. */
export function spreadOf(
  bid: BookLevel | undefined,
  ask: BookLevel | undefined,
): { spread: Ticks; midTwice: bigint } | null {
  if (bid === undefined || ask === undefined) return null;
  return { spread: (ask.price - bid.price) as Ticks, midTwice: ask.price + bid.price };
}

/** Bid share of the shown quantity, in whole percent (the imbalance bar). */
export function bidShare(bids: readonly BookLevel[], asks: readonly BookLevel[]): bigint | null {
  let b = 0n;
  let a = 0n;
  for (const l of bids) b += l.qty;
  for (const l of asks) a += l.qty;
  return wholePercent(b, a + b);
}
