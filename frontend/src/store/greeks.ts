// An option's derived IV and greeks at its mark (black76.ts), from the
// market store: the forward of its expiry and the simulated time.

import { derive, deriveAtVol, solverNumber, type Derived } from './black76';
import { ivAtStrike, type StrikeIv } from './volMath';
import type { Instrument, MarketStore } from './market';
import { compareDecimal, exact, type Exact, type PublishedDecimal, floorMinute } from '../units';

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

/**
 * IV and greeks as shown: one IV a strike, the one its out of the money
 * option's mark gives (`isOtm`), for the call and the put. The in the money
 * mark is mostly intrinsic: a tick of it moves the IV it inverts to by
 * far more than the market does, so the two legs of a strike disagreed.
 * With no IV there, the leg's own mark, else `model` (QA 83): Black-76 at
 * the smile's IV for the strike.
 *
 * A mark with no volatility (at or below intrinsic, zero, or under the
 * least time value: black76.ts) is common in the wings: a deep ITM call
 * marked at its discounted intrinsic, a far OTM put marked at 0. Its leg
 * then showed "—" while the other leg of the strike showed values. Now
 * both legs show values: the leg without one takes the smile's IV at its
 * strike, and the UI sets it apart (italic, a "smile" title), so a deep
 * ITM call reads its limit delta (1.00, a put -1.00) like its neighbours.
 * `null` only when the expiry has no smile at all (no mark with an IV).
 */
export interface Shown extends Derived {
  /** The values are Black-76 at the smile's IV for the strike, not solved from the mark. */
  readonly model: boolean;
  /** The IV is the one of the other option of the strike, the out of the money one. */
  readonly paired: boolean;
}

/** The titles of a shown greek: from the mark, from the strike's other option, or from the smile. */
export const MARK_TITLE = 'Derived: Black-76 on the mark and the forward';
export const SMILE_TITLE =
  'Model: the mark has no implied volatility (at or below intrinsic, or too little time value); Black-76 at the smile IV for this strike';
export const PAIR_TITLE =
  "Derived: Black-76 on the forward at the IV of this strike's out of the money option";
export const shownTitle = (d: Shown | null): string =>
  d?.model ? SMILE_TITLE : d?.paired ? PAIR_TITLE : MARK_TITLE;

// The options of one expiry and underlying, by strike, kept per listing
// (`instrumentList` keeps its array until the listing changes).
const byExpiry = new WeakMap<readonly Instrument[], Map<string, Instrument[]>>();

function expiryOptions(store: MarketStore, i: Instrument): readonly Instrument[] {
  const list = store.instrumentList();
  let groups = byExpiry.get(list);
  if (groups === undefined) {
    groups = new Map();
    for (const o of list) {
      if (o.kind !== 'Option') continue;
      const key = `${o.underlying ?? ''}|${o.expiry.toString()}`;
      const g = groups.get(key);
      if (g === undefined) groups.set(key, [o]);
      else g.push(o);
    }
    byExpiry.set(list, groups);
  }
  return groups.get(`${i.underlying ?? ''}|${i.expiry.toString()}`) ?? [];
}

/** Whether an option's mark gives its strike's IV: a call at or above the forward, a put below (ECON 6.6.1). */
const isOtm = (call: boolean, strike: PublishedDecimal, forward: PublishedDecimal): boolean =>
  call ? compareDecimal(strike, forward) >= 0 : compareDecimal(strike, forward) < 0;

/** The other option of `i`'s strike (its put or its call), or undefined. */
export const otherLeg = (
  store: MarketStore,
  i: Instrument | null | undefined,
): Instrument | undefined =>
  i?.kind !== 'Option'
    ? undefined
    : expiryOptions(store, i).find(
        (o) => o.kind === 'Option' && o.strike === i.strike && o.putCall !== i.putCall,
      );

/**
 * The smile's IV at `i`'s strike: per strike, the IV of the out of the
 * money leg's mark (the side the engine inverts, ECON 6.6.1; a call at or
 * above the forward, a put below), else the other leg's; between strikes
 * linear in the strike, beyond the last strike with one flat. `null` when
 * no option of the expiry has an IV.
 */
export function smileIvAt(
  store: MarketStore,
  i: Instrument,
  forward: PublishedDecimal,
  now: bigint,
): number | null {
  const ivs = new Map<PublishedDecimal, { otm: number | null; itm: number | null }>();
  for (const o of expiryOptions(store, i)) {
    const iv = derivedOf(store, o, forward, now)?.iv ?? null;
    if (iv === null) continue;
    const otm = isOtm(o.putCall === 'Call', o.strike, forward);
    const node = ivs.get(o.strike) ?? { otm: null, itm: null };
    ivs.set(o.strike, otm ? { ...node, otm: iv } : { ...node, itm: iv });
  }
  const nodes: StrikeIv[] = [];
  for (const [k, n] of ivs) {
    const iv = n.otm ?? n.itm;
    if (iv !== null) nodes.push({ strike: solverNumber(exact(k)), iv });
  }
  return ivAtStrike(nodes, solverNumber(exact(i.strike)));
}

/**
 * IV and greeks of `i` as shown: at the IV of its strike's out of the money
 * option, else from its mark, else from the smile (`model`); null as
 * `derivedOf` with no smile.
 */
export function shownOf(
  store: MarketStore,
  i: Instrument | null | undefined,
  forward: PublishedDecimal | null,
  now: bigint | null,
): Shown | null {
  if (i?.kind !== 'Option' || forward === null || now === null || i.expiry <= now) return null;
  // A strike with no mark yet is not shown as a model value: the chain
  // waits for the mark, as before.
  if (store.mark(i.id) === null) return null;
  const at = (vol: number): Derived | null =>
    deriveAtVol(exact(forward), exact(i.strike), vol, i.expiry - now, i.putCall === 'Call');
  if (!isOtm(i.putCall === 'Call', i.strike, forward)) {
    const strikeIv = derivedOf(store, otherLeg(store, i), forward, now)?.iv;
    const p = strikeIv === undefined ? null : at(strikeIv);
    if (p !== null) return { ...p, model: false, paired: true };
  }
  const d = derivedOf(store, i, forward, now);
  if (d !== null) return { ...d, model: false, paired: false };
  const vol = smileIvAt(store, i, forward, now);
  const m = vol === null ? null : at(vol);
  return m === null ? null : { ...m, model: true, paired: false };
}

/** `shownOf` with the forward and the time read from the store, as `derivedNow`. */
export const shownNow = (store: MarketStore, i: Instrument | null | undefined): Shown | null =>
  i === null || i === undefined
    ? null
    : shownOf(store, i, store.forward(i.expiry)?.value ?? null, floorMinute(store.simulatedTime()));
