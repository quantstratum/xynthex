// "Already across the level", as the venue decides it (core triggers.rs,
// `crossed`): last compares in ticks with the trade price; mark and index
// compare the level's exact price (level times tick) with the exact value,
// not one floored to the tick. One helper for the Stop form, TP/SL and
// Re-place.
import type { Instrument, MarketStore } from '../store/market';
import {
  exact,
  exactCmp,
  exactRound,
  priceDecimals,
  priceExact,
  showExact,
  snapToTick,
  type Exact,
  type Ticks,
} from '../units';
import type { TriggerOp, TriggerSource } from '../wire/orders';

/** The source's value now, exact, or `null` when none is known. */
export function sourceValue(
  market: MarketStore,
  i: Instrument,
  source: TriggerSource,
): Exact | null {
  if (market.connectionState() !== 'open') return null;
  if (source === 'last') {
    const p = market.trades(i.id)[0]?.price;
    return p === undefined ? null : priceExact(p, i.tick);
  }
  const v = source === 'mark' ? market.mark(i.id) : (market.indexValue()?.value ?? null);
  return v === null ? null : exact(v);
}

/** True when the trigger fires at the source's next value: as the core compares. */
export function triggerCrossed(op: TriggerOp, level: Ticks, i: Instrument, v: Exact): boolean {
  const c = exactCmp(v, priceExact(level, i.tick));
  return op === 'atOrAbove' ? c >= 0 : c <= 0;
}

/**
 * A source value on screen, grouped, at the decimals of the instrument's
 * prices: "mark 999.85", not "mark 999.849254" (QA 47). Next to a
 * `level`, a value the rounding would put on the level (or past it) while
 * the exact value is not gets the further decimals that tell them apart
 * ("999.849" by a level of 999.85), at most the published ones: the
 * check itself (`triggerCrossed`) compares the exact value.
 */
export function showValue(v: Exact, i: Instrument, level: Ticks | null = null): string {
  const least = priceDecimals(i.tick);
  if (level === null) return showExact(v, least);
  const at = priceExact(level, i.tick);
  const side = exactCmp(v, at);
  for (let d = least; d < v.scale; d++) {
    if (exactCmp(exactRound(v, d), at) === side) return showExact(v, d);
  }
  return showExact(v, Math.max(least, v.scale));
}

/**
 * Where the market child of a trigger already across fills (QA 63): near
 * the last trade, else near the mark (on the side's worse tick), not at
 * the level the price has passed. `null` when neither is known.
 */
export function fillNear(
  market: MarketStore,
  i: Instrument,
  up: boolean,
): { readonly at: Ticks; readonly what: 'last' | 'mark' } | null {
  if (market.connectionState() !== 'open') return null;
  const last = market.trades(i.id)[0]?.price;
  if (last !== undefined) return { at: last, what: 'last' };
  const m = market.mark(i.id);
  const at = m === null ? null : snapToTick(m, i.tick, up);
  return at === null ? null : { at, what: 'mark' };
}

/**
 * `acrossText` for the Stop tab's one line, short enough to show whole in
 * the narrowest ticket (312 px at 768 and 1024 wide; QA 63): the full
 * sentence is in the line's title.
 */
export function acrossShort(source: TriggerSource): string {
  return source === 'last'
    ? 'Already across: fires on the next trade'
    : `Already across: fires at the next ${source} update`;
}

/** When a trigger already across fires, in words: last waits for a trade. */
export function acrossText(source: TriggerSource): string {
  return source === 'last'
    ? 'Already across the level: it fires on the next trade at or past it'
    : `Already across the level: it fires at the next ${source} update`;
}
