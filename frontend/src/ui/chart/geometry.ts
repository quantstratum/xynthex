// Canvas geometry for the candle and depth charts (XM8-02). The one place
// besides `SeriesChart` where ticks, lots and published decimals become
// `number`: as pixels' input only, never shown as text and never sent
// (ADR 0015 decision 4). Text on the charts is formatted by `units.ts`.

import type { BookLevel } from '../../store/book';
import type { Candle } from '../../store/candles';
import { formatExact, formatGeometry, type Exact, type PublishedDecimal } from '../../units';

/** Chart time: whole simulated seconds. */
export type Seconds = number & { readonly __seconds: unique symbol };

const NS = 1_000_000_000n;

export const toSeconds = (t: bigint): Seconds => Number(t / NS) as Seconds;

/** One bar as numbers. */
export interface BarGeometry {
  readonly time: Seconds;
  readonly open: number;
  readonly high: number;
  readonly low: number;
  readonly close: number;
  readonly volume: number;
  readonly pq: number;
}

/** The scales of an instrument, as numbers. */
export interface Scale {
  readonly tick: number;
  readonly lot: number;
}

export const scaleOf = (tick: PublishedDecimal, lot: PublishedDecimal): Scale => ({
  tick: Number(tick),
  lot: Number(lot),
});

export const barGeometry = (b: Candle, s: Scale): BarGeometry => ({
  time: toSeconds(b.t),
  open: Number(b.open) * s.tick,
  high: Number(b.high) * s.tick,
  low: Number(b.low) * s.tick,
  close: Number(b.close) * s.tick,
  volume: Number(b.volume) * s.lot,
  pq: Number(b.pq) * s.tick * s.lot,
});

/** Sums of price times quantity and of quantity (ticks times lots, lots) as chart numbers. */
export const sumsGeometry = (
  pq: bigint,
  volume: bigint,
  s: Scale,
): { readonly pq: number; readonly volume: number } => ({
  pq: Number(pq) * s.tick * s.lot,
  volume: Number(volume) * s.lot,
});

/** A price in ticks as a chart coordinate. */
export const priceGeometry = (ticks: bigint, s: Scale): number => Number(ticks) * s.tick;

/** An exact value (an average price) as a chart coordinate. */
export const exactGeometry = (v: Exact): number => Number(formatExact(v));

/** The x of the book's mid (halfway between the best bid and ask), or null with a side empty. */
export function depthMidX(
  bids: readonly BookLevel[],
  asks: readonly BookLevel[],
  s: Scale,
): number | null {
  const b = bids[0];
  const a = asks[0];
  if (b === undefined || a === undefined) return null;
  return ((Number(b.price) + Number(a.price)) / 2) * s.tick;
}

/**
 * Aligned depth data for uPlot: x ascending prices, bid totals left, ask
 * totals right (each side's levels already cumulative). Each side also
 * gets a flat tail out to the edge and, with both sides, a step in to the
 * mid, so even a single level draws as an area (one point draws nothing).
 */
export function depthData(
  bids: readonly BookLevel[],
  asks: readonly BookLevel[],
  s: Scale,
): [number[], (number | null)[], (number | null)[]] {
  const x: number[] = [];
  const b: (number | null)[] = [];
  const a: (number | null)[] = [];
  const px = (l: BookLevel) => Number(l.price) * s.tick;
  const qty = (l: BookLevel) => Number(l.qty) * s.lot;
  const bestBid = bids[0];
  const bestAsk = asks[0];
  const deepBid = bids[bids.length - 1];
  const deepAsk = asks[asks.length - 1];
  // The tails: the spread, or ten ticks when there is no spread to measure.
  const spread = bestBid && bestAsk ? px(bestAsk) - px(bestBid) : 0;
  const pad = spread > 0 ? spread : 10 * s.tick;
  if (deepBid) {
    x.push(px(deepBid) - pad);
    b.push(qty(deepBid));
    a.push(null);
  }
  for (let i = bids.length - 1; i >= 0; i--) {
    const l = bids[i];
    if (l === undefined) continue;
    x.push(px(l));
    b.push(qty(l));
    a.push(null);
  }
  if (bestBid && bestAsk) {
    // Both sides meet at the mid.
    x.push((px(bestBid) + px(bestAsk)) / 2);
    b.push(qty(bestBid));
    a.push(qty(bestAsk));
  } else if (bestBid) {
    x.push(px(bestBid) + pad);
    b.push(qty(bestBid));
    a.push(null);
  } else if (bestAsk) {
    x.push(px(bestAsk) - pad);
    b.push(null);
    a.push(qty(bestAsk));
  }
  for (const l of asks) {
    x.push(px(l));
    b.push(null);
    a.push(qty(l));
  }
  if (deepAsk) {
    x.push(px(deepAsk) + pad);
    b.push(null);
    a.push(qty(deepAsk));
  }
  return [x, b, a];
}

/**
 * The level the depth chart shows at chart x `x`: on the bid side, the
 * deepest bid at or above `x` (its running total is the size bid at that
 * price or better); on the ask side, the deepest ask at or below. Between
 * the best prices the nearer side's best level; past the ends, the deepest.
 * The level is returned exact, for the readout to format by `units.ts`.
 */
export function depthAt(
  bids: readonly BookLevel[],
  asks: readonly BookLevel[],
  x: number,
  s: Scale,
): { readonly side: 'bid' | 'ask'; readonly level: BookLevel } | null {
  const px = (l: BookLevel) => Number(l.price) * s.tick;
  const bestBid = bids[0];
  const bestAsk = asks[0];
  if (bestBid === undefined && bestAsk === undefined) return null;
  const onBids =
    bestAsk === undefined || (bestBid !== undefined && x <= (px(bestBid) + px(bestAsk)) / 2);
  const side = onBids ? bids : asks;
  let at = side[0];
  for (const l of side) {
    if (onBids ? px(l) >= x : px(l) <= x) at = l;
    else break;
  }
  return at === undefined ? null : { side: onBids ? 'bid' : 'ask', level: at };
}

/**
 * The size axis' marks: whole lots on the largest 1, 2, 5 step at or below
 * half of `max` (a chart value), so two to five marks, each with its whole
 * lot count for the label (`lotCount` in `units.ts` makes it lots). Marks
 * stop before the first count that is not a safe integer: never a throw.
 */
export function sizeTicks(max: number, s: Scale): { readonly at: number; readonly lots: number }[] {
  if (!(max > 0) || !(s.lot > 0)) return [];
  const maxLots = max / s.lot;
  const half = maxLots / 2;
  let step = 1;
  if (half >= 1) {
    const p = 10 ** Math.floor(Math.log10(half));
    step = [5, 2, 1].map((m) => m * p).find((v) => v <= half) ?? p;
  }
  const out: { at: number; lots: number }[] = [];
  for (let k = step; k <= maxLots && Number.isSafeInteger(k); k += step)
    out.push({ at: k * s.lot, lots: k });
  return out;
}

/**
 * Where the chart draws value tags (true y in px, any order): a tag closer
 * than `tagPx` to its neighbour is moved, the one farther from the pane's
 * middle `mid`, to exactly `tagPx` from it and away from it (as the chart
 * keeps tags apart).
 */
export function placedTags(tagYs: readonly number[], mid: number, tagPx: number): number[] {
  const ys = tagYs.filter((y) => Number.isFinite(y)).sort((x, y) => x - y);
  for (let i = 1; i < ys.length; i++) {
    const a = ys[i - 1] ?? 0;
    const b = ys[i] ?? 0;
    if (b - a >= tagPx) continue;
    if (Math.abs(b - mid) >= Math.abs(a - mid)) ys[i] = a + tagPx;
    else ys[i - 1] = b - tagPx;
  }
  return ys;
}

/**
 * Tick labels that give way to axis tags: `decimals` places, and an empty
 * label for a tick whose y (`at`, in px) is within `clearPx` of where a tag
 * is drawn (`placedTags`). Half a tag plus half a label's digits is where
 * they touch, so `clearPx` is about that: a label clear of every tag stays.
 */
export function tickLabelsClearOf(
  prices: readonly number[],
  at: (price: number) => number | null,
  tagYs: readonly number[],
  o: { readonly tagPx: number; readonly clearPx: number; readonly mid: number },
  decimals: number,
): string[] {
  const spots = placedTags(tagYs, o.mid, o.tagPx);
  return prices.map((p) => {
    const y = at(p);
    return y !== null && spots.some((t) => Math.abs(y - t) < o.clearPx)
      ? ''
      : formatGeometry(p, decimals);
  });
}

/**
 * Whether an axis has moved enough to make its tick labels again: a tag
 * more or less, or any position (tags or scale) moved by more than `px`.
 */
export function axisMoved(was: readonly number[] | null, now: readonly number[], px = 2): boolean {
  if (was === null || was.length !== now.length) return true;
  return now.some((v, i) => Math.abs(v - (was[i] ?? v)) > px);
}

/**
 * An autoscale range widened to hold `levels` (the RSI's 70 and 30): the
 * chart's own range, or the levels alone when it has none.
 */
export function rangeWithLevels<
  T extends { priceRange: { minValue: number; maxValue: number } | null },
>(
  r: T | null,
  levels: readonly number[],
): T | { priceRange: { minValue: number; maxValue: number } } {
  const lo = Math.min(...levels);
  const hi = Math.max(...levels);
  const pr = r?.priceRange ?? null;
  if (r === null || pr === null) return { priceRange: { minValue: lo, maxValue: hi } };
  return {
    ...r,
    priceRange: { minValue: Math.min(lo, pr.minValue), maxValue: Math.max(hi, pr.maxValue) },
  };
}
