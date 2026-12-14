// The options chain's layout logic: which strike is at the money, which
// side is in the money, where the forward falls, which rows are shown, and
// the smile's summary figures. Exact comparisons on the published
// decimals; the smile figures are derived (see black76.ts).

import {
  compareDecimal,
  exact,
  exactInt,
  exactMul,
  exactSign,
  exactSub,
  formatExact,
  type Exact,
  type PublishedDecimal,
} from '../units';

/** Index of the strike nearest the forward (the lower one on a tie), or -1. */
export function atmIndex(
  strikes: readonly PublishedDecimal[],
  forward: PublishedDecimal | null,
): number {
  if (forward === null || strikes.length === 0) return -1;
  // The first strike at or above the forward, and the one before it.
  const above = strikes.findIndex((k) => compareDecimal(k, forward) >= 0);
  if (above === -1) return strikes.length - 1;
  if (above === 0) return 0;
  const lo = strikes[above - 1];
  const hi = strikes[above];
  if (lo === undefined || hi === undefined) return above;
  // Nearer by exact difference: forward - lo against hi - forward.
  return compareDecimal(diff(forward, lo), diff(hi, forward)) <= 0 ? above - 1 : above;
}

/** `a - b` of two published decimals, exactly. */
const diff = (a: PublishedDecimal, b: PublishedDecimal): PublishedDecimal =>
  formatExact(exactSub(exact(a), exact(b))) as PublishedDecimal;

/**
 * The ATM with a dead band (hysteresis) for the window and the ATM row: it
 * stays at `prev` (the last ATM strike) until the forward is past the
 * midpoint between it and the new nearest strike by more than `bandPercent`% of
 * that strike step. A forward that hovers on a midpoint does not move the
 * rows. ITM shading and the forward line keep the exact forward.
 */
export function atmWithBand(
  strikes: readonly PublishedDecimal[],
  forward: PublishedDecimal | null,
  prev: PublishedDecimal | null,
  bandPercent = 10n,
): number {
  const raw = atmIndex(strikes, forward);
  if (forward === null || prev === null || raw < 0) return raw;
  const held = strikes.indexOf(prev);
  const next = strikes[raw];
  if (held < 0 || held === raw || next === undefined || Math.abs(held - raw) > 1) return raw;
  // past = |F - mid| - band * |next - prev|, exactly: 2F - prev - next
  // against band * 2 * step, in hundredths of the band.
  const f2 = exactSub(exactSub(exact(forward), exact(prev)), exactSub(exact(next), exact(forward)));
  const step = exactSub(exact(next), exact(prev));
  const pct = exactMul(exactInt(bandPercent), exactInt(2n));
  const lhs = exactMul(f2, exactInt(100n));
  const rhs = exactMul(step, pct);
  // Both share the sign of next - prev: compare the magnitudes.
  const abs = (v: Exact) => (exactSign(v) < 0 ? exactSub(exactInt(0n), v) : v);
  return exactSign(exactSub(abs(lhs), abs(rhs))) > 0 ? raw : held;
}

/** A call is in the money below the forward, a put above it. */
export function inTheMoney(
  side: 'call' | 'put',
  strike: PublishedDecimal,
  forward: PublishedDecimal | null,
): boolean {
  if (forward === null) return false;
  const c = compareDecimal(strike, forward);
  return side === 'call' ? c < 0 : c > 0;
}

/** The row after which the forward line is drawn: the last strike below the forward, or -1. */
export function forwardAfter(
  strikes: readonly PublishedDecimal[],
  forward: PublishedDecimal | null,
): number {
  if (forward === null) return -1;
  let at = -1;
  strikes.forEach((k, n) => {
    if (compareDecimal(k, forward) < 0) at = n;
  });
  return at;
}

/**
 * The strikes window: `ATM ±n`, or every strike when `n` is null. With no
 * ATM yet (no forward) a window is empty: nothing is shown or watched until
 * the forward places it, rather than the whole chain for a moment.
 */
export function strikeWindow(count: number, atm: number, n: number | null): [number, number] {
  if (n === null) return [0, count];
  if (atm < 0) return [0, 0];
  return [Math.max(0, atm - n), Math.min(count, atm + n + 1)];
}

// The smile's float math (25Δ interpolation, RR, BF) lives in volMath.ts.
export { ivAtDelta, riskReversal, type SmilePoint } from './volMath';
