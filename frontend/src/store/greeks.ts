// An option's derived IV and greeks at its mark (black76.ts), from the
// market store: the forward of its expiry and the simulated time.

import { derive, type Derived } from './black76';
import type { Instrument, MarketStore } from './market';
import { exact, type Exact, type PublishedDecimal, floorMinute } from '../units';

// Solving IV is the costly step: the same inputs give the same answer, so
// each result is kept by its inputs (bounded: cleared when it grows past
// `KEPT`). A render that changes nothing solves nothing.
const KEPT = 4_096;
const solved = new Map<string, Derived | null>();

/** `derive` on published inputs, cached by their exact text. */
export function deriveCached(
  forward: PublishedDecimal,
  strike: PublishedDecimal,
  price: Exact,
  priceKey: string,
  nsToExpiry: bigint,
  call: boolean,
): Derived | null {
  const key = `${forward}|${strike}|${priceKey}|${nsToExpiry.toString()}|${call ? 'C' : 'P'}`;
  const hit = solved.get(key);
  if (hit !== undefined) return hit;
  if (solved.size >= KEPT) solved.clear();
  const d = derive(exact(forward), exact(strike), price, nsToExpiry, call);
  solved.set(key, d);
  return d;
}

/** IV and greeks of `i` at its mark, or null (not an option, no mark or forward, expired, out of bounds). */
export function derivedOf(
  store: MarketStore,
  i: Instrument | null | undefined,
  forward: PublishedDecimal | null,
  now: bigint | null,
): Derived | null {
  if (i?.kind !== 'Option' || forward === null || now === null) return null;
  const mark = store.mark(i.id);
  if (mark === null) return null;
  return deriveCached(forward, i.strike, exact(mark), mark, i.expiry - now, i.putCall === 'Call');
}

/** The same, with the forward and the time read from the store. */
/**
 * Derived at the time floored to the minute, as the chain's: the header's
 * values then share the chain's cache keys instead of adding one per release.
 */
export const derivedNow = (store: MarketStore, i: Instrument | null | undefined): Derived | null =>
  i === null || i === undefined
    ? null
    : derivedOf(
        store,
        i,
        store.forward(i.expiry)?.value ?? null,
        floorMinute(store.simulatedTime()),
      );
