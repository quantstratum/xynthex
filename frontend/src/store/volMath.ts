// Arithmetic on derived volatilities and greeks (XM8-03). They are numbers
// out of the Black-76 solver (black76.ts), indicators and never money:
// this module and black76.ts are the only places that compute on them, so
// the UI only formats. Volatility points are IV x 100.

import { formatGeometry } from '../units';
/** One point of the smile: an option's delta and IV (derived). */
export interface SmilePoint {
  readonly delta: number;
  readonly iv: number;
}

/** IV at `delta` by linear interpolation between the two nearest points, or null outside. */
export function ivAtDelta(points: readonly SmilePoint[], delta: number): number | null {
  const s = [...points].sort((a, b) => a.delta - b.delta);
  for (let n = 1; n < s.length; n++) {
    const a = s[n - 1];
    const b = s[n];
    if (a === undefined || b === undefined) continue;
    if (delta >= a.delta && delta <= b.delta) {
      if (b.delta === a.delta) return a.iv;
      return a.iv + ((b.iv - a.iv) * (delta - a.delta)) / (b.delta - a.delta);
    }
  }
  return null;
}

/** One strike of the smile: its strike and IV (derived), as numbers. */
export interface StrikeIv {
  readonly strike: number;
  readonly iv: number;
}

/**
 * The smile's IV at `strike` (QA 83): linear in the strike between the two
 * nearest nodes, flat beyond the first and the last; null with no node.
 */
export function ivAtStrike(nodes: readonly StrikeIv[], strike: number): number | null {
  const s = [...nodes].sort((a, b) => a.strike - b.strike);
  const first = s[0];
  const last = s[s.length - 1];
  if (first === undefined || last === undefined) return null;
  if (strike <= first.strike) return first.iv;
  if (strike >= last.strike) return last.iv;
  for (let n = 1; n < s.length; n++) {
    const a = s[n - 1];
    const b = s[n];
    if (a === undefined || b === undefined || strike > b.strike) continue;
    if (b.strike === a.strike) return a.iv;
    return a.iv + ((b.iv - a.iv) * (strike - a.strike)) / (b.strike - a.strike);
  }
  return last.iv;
}

/**
 * The 25-delta risk reversal and butterfly, in volatility points:
 * `RR = IV(25Δ call) - IV(25Δ put)`, `BF = (IV(25Δ call) + IV(25Δ put)) / 2 - ATM IV`.
 */
export function riskReversal(
  calls: readonly SmilePoint[],
  puts: readonly SmilePoint[],
  atm: number | null,
): { rr: number | null; bf: number | null } {
  const c = ivAtDelta(calls, 0.25);
  const p = ivAtDelta(puts, -0.25);
  if (c === null || p === null) return { rr: null, bf: null };
  return { rr: (c - p) * 100, bf: atm === null ? null : ((c + p) / 2 - atm) * 100 };
}

/** An IV (a fraction) in volatility points, or null. */
export const volPoints = (iv: number | null | undefined): number | null =>
  iv === null || iv === undefined ? null : iv * 100;

/** The mean of the IVs there are (the ATM call and put), or null with none. */
export function meanIv(ivs: readonly (number | null | undefined)[]): number | null {
  const v = ivs.filter((x): x is number => x !== null && x !== undefined);
  return v.length === 0 ? null : v.reduce((a, b) => a + b, 0) / v.length;
}

/**
 * The skew at one strike in volatility points, call IV less put IV: the
 * same convention as the risk reversal (call less put).
 */
export const skewPoints = (callIv: number | null, putIv: number | null): number | null =>
  callIv === null || putIv === null ? null : (callIv - putIv) * 100;

/** The change of an IV in volatility points, `now - then`, or null. */
export const volChange = (now: number | null, then: number | null): number | null =>
  now === null || then === null ? null : (now - then) * 100;

/** A position's delta in the underlying: the option's delta times the size (in the underlying). */
export const scaledDelta = (delta: number, size: number): number => delta * size;

/** `HH:MM` of seconds since the epoch, for the axis. */
export function clockOf(s: number, seconds: boolean): string {
  const day = ((s % 86_400) + 86_400) % 86_400;
  const two = (v: number) => `${v < 10 ? '0' : ''}${String(v)}`;
  const hm = `${two(Math.floor(day / 3600))}:${two(Math.floor((day % 3600) / 60))}`;
  return seconds ? `${hm}:${two(Math.floor(day % 60))}` : hm;
}

/** An axis value in thousands (`25.4k`). */
export function formatGeometryShort(v: number, step = 0, largest = v): string {
  // A compact axis label: one unit for the whole axis (M when its largest
  // tick reaches a million, k below), with the decimals the tick step needs.
  // The steps are 1, 2 or 5 x 10^n (AXIS_INCREMENTS), so those decimals
  // are exact: neighbouring labels differ by exactly the step.
  const unit = Math.abs(largest) >= 1e6 ? 1e6 : 1e3;
  const suffix = unit === 1e6 ? 'M' : 'k';
  const need = step > 0 ? Math.ceil(-Math.log10(step / unit) - 1e-9) : 1;
  const dp = Math.min(6, Math.max(unit === 1e6 ? 2 : 1, need));
  return `${formatGeometry(v / unit, dp)}${suffix}`;
}

/**
 * An axis label with the decimals its tick step needs (at least `least`),
 * so neighbouring labels differ: a skew axis in 0.2 steps reads 0.2, 0.4,
 * never 0.0 on every tick.
 */
export function formatAxis(v: number, step: number, least = 0): string {
  const need = step > 0 ? Math.ceil(-Math.log10(step) - 1e-9) : least;
  return formatGeometry(v, Math.min(8, Math.max(least, need)));
}

/** The skew axis: at least -1 to +1 vol points, so a near-zero skew reads as flat. */
export function skewRange(min: number | null, max: number | null): [number, number] {
  const lo = Math.min(min ?? -1, -1);
  const hi = Math.max(max ?? 1, 1);
  // A skew beyond the floor gets 5% of the span as room, off the plot's edge.
  const pad = (hi - lo) * 0.05;
  return [lo < -1 ? lo - pad : lo, hi > 1 ? hi + pad : hi];
}

/** Axis tick steps of 1, 2 or 5 x 10^n (no 2.5), from 1e-6 to 5e12. */
export const AXIS_INCREMENTS: readonly number[] = Array.from(
  { length: 19 },
  (_, k) => 10 ** (k - 6),
).flatMap((p) => [p, 2 * p, 5 * p]);

/**
 * The x range of a chart fitted to the plotted points: from the least to
 * the greatest x where some series has a value, widened by `margin` of the
 * span on each side (half a unit around a single point). `null` when
 * nothing is plotted (the chart keeps its own range).
 */
export function fitRange(
  x: readonly number[],
  values: readonly (readonly (number | null)[])[],
  margin = 0.04,
  /** A marker that must stay in view (the forward on the smile). */
  keep: number | null = null,
): [number, number] | null {
  let lo = Infinity;
  let hi = -Infinity;
  x.forEach((v, i) => {
    if (!Number.isFinite(v) || !values.some((s) => s[i] !== null && s[i] !== undefined)) return;
    lo = Math.min(lo, v);
    hi = Math.max(hi, v);
  });
  if (lo > hi) return null;
  if (keep !== null && Number.isFinite(keep)) {
    lo = Math.min(lo, keep);
    hi = Math.max(hi, keep);
  }
  const pad = hi === lo ? Math.max(0.5, Math.abs(lo) * margin) : (hi - lo) * margin;
  return [lo - pad, hi + pad];
}
