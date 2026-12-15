// Implied volatility and greeks of an option, derived in the client: the
// protocol publishes neither. Black-76 on the option forward (the venue's
// `optionForward` for the expiry), undiscounted: the options settle in
// USDC at expiry and the run has no rate, so the discount factor is 1.
//
// The inputs are exact (published decimals and simulated nanoseconds);
// they become `number` here only, inside the solver, and the results are
// indicators shown as text through `units.formatGeometry`, never sent and
// never used as a price (ADR 0015 decision 5).
//
// Accuracy: the normal CDF is Hart's double precision algorithm (as given
// by West, 2005), absolute error under 1e-14. The solver brackets the volatility in
// [VOL_MIN, VOL_MAX] and bisects with Newton steps until the model price
// is within PRICE_TOL of the mark (relative to the forward) or the
// bracket is narrower than VOL_TOL; a mark outside the no-arbitrage bounds
// (below intrinsic or above the forward or strike) has no volatility and
// gives `null`. So does a mark whose time value (the mark less intrinsic)
// is under MIN_TIME_VALUE of the forward: the engine's `book_vol` drops
// those observations by the same rule (ECON 6.6.6 `min_time_value`), and
// a mark of a few quanta inverts to noise (a 0.000001 mark solved to the
// solver's first guess, 50%). Such an option takes its IV from the smile
// at its strike instead (greeks.ts, QA 83).
//
// Time basis: ACT/365 on the simulated clock. The time to expiry is the
// simulated nanoseconds from now to the expiry over 365 days of 86,400 s
// (no calendar, no weekends), so the volatility is per simulated year and
// theta is the value lost per simulated day (the year's theta / 365).

import { formatExact, type Exact } from '../units';

/** Volatility bounds of the solver: 0.01% to 500% a year. */
export const VOL_MIN = 1e-4;
export const VOL_MAX = 5;
/** Price tolerance, as a fraction of the forward. */
export const PRICE_TOL = 1e-9;
/** Least time value of an invertible mark, as a fraction of the forward (ECON 6.6.6 default). */
export const MIN_TIME_VALUE = 1e-5;
/** Volatility tolerance (absolute). */
export const VOL_TOL = 1e-7;
const MAX_STEPS = 100;

const NS_PER_YEAR = 365 * 86_400 * 1e9;

/** The model's inputs as numbers. */
interface Inputs {
  readonly f: number;
  readonly k: number;
  readonly t: number;
  readonly call: boolean;
}

/** An option's derived figures: IV a year, and the greeks per unit of the underlying. */
export interface Derived {
  /** Implied volatility, a fraction a year (0.463 is 46.3%). */
  readonly iv: number;
  readonly delta: number;
  readonly gamma: number;
  /** Per one volatility point (0.01). */
  readonly vega: number;
  /** Per calendar day. */
  readonly theta: number;
}

const num = (v: Exact): number => Number(formatExact(v));

/** An exact value as the solver's number (a strike on the smile's axis, greeks.ts). */
export const solverNumber = num;

/** The standard normal CDF: Hart's algorithm 5666 (West, 2005), error under 1e-14. */
export function normCdf(x: number): number {
  const z = Math.abs(x);
  let c = 0;
  if (z <= 37) {
    const e = Math.exp((-z * z) / 2);
    if (z < 7.07106781186547) {
      let n = 3.52624965998911e-2 * z + 0.700383064443688;
      n = n * z + 6.37396220353165;
      n = n * z + 33.912866078383;
      n = n * z + 112.079291497871;
      n = n * z + 221.213596169931;
      n = n * z + 220.206867912376;
      let d = 8.83883476483184e-2 * z + 1.75566716318264;
      d = d * z + 16.064177579207;
      d = d * z + 86.7807322029461;
      d = d * z + 296.564248779674;
      d = d * z + 637.333633378831;
      d = d * z + 793.826512519948;
      d = d * z + 440.413735824752;
      c = (e * n) / d;
    } else {
      let b = z + 0.65;
      b = z + 4 / b;
      b = z + 3 / b;
      b = z + 2 / b;
      b = z + 1 / b;
      c = e / b / 2.506628274631;
    }
  }
  return x > 0 ? 1 - c : c;
}

const normPdf = (x: number): number => Math.exp((-x * x) / 2) / Math.sqrt(2 * Math.PI);

/** Black-76 price, undiscounted. */
export function black76(f: number, k: number, t: number, vol: number, call: boolean): number {
  const sd = vol * Math.sqrt(t);
  const d1 = (Math.log(f / k) + (sd * sd) / 2) / sd;
  const d2 = d1 - sd;
  return call ? f * normCdf(d1) - k * normCdf(d2) : k * normCdf(-d2) - f * normCdf(-d1);
}

function greeks({ f, k, t, call }: Inputs, vol: number): Derived {
  const rt = Math.sqrt(t);
  const d1 = (Math.log(f / k) + (vol * vol * t) / 2) / (vol * rt);
  const pdf = normPdf(d1);
  return {
    iv: vol,
    delta: call ? normCdf(d1) : normCdf(d1) - 1,
    gamma: pdf / (f * vol * rt),
    vega: (f * pdf * rt) / 100,
    theta: -(f * pdf * vol) / (2 * rt) / 365,
  };
}

/** The volatility whose Black-76 price is `price`, or `null` (out of bounds, or no convergence). */
export function impliedVol(i: Inputs, price: number): number | null {
  const { f, k, t, call } = i;
  if (!(f > 0 && k > 0 && t > 0 && price > 0)) return null;
  const intrinsic = Math.max(0, call ? f - k : k - f);
  const cap = call ? f : k;
  if (price - intrinsic < MIN_TIME_VALUE * f || price >= cap) return null;
  let lo = VOL_MIN;
  let hi = VOL_MAX;
  if (black76(f, k, t, lo, call) > price || black76(f, k, t, hi, call) < price) return null;
  let vol = 0.5;
  for (let n = 0; n < MAX_STEPS; n++) {
    const diff = black76(f, k, t, vol, call) - price;
    if (Math.abs(diff) <= PRICE_TOL * f) return vol;
    if (diff > 0) hi = vol;
    else lo = vol;
    if (hi - lo < VOL_TOL) return vol;
    const vega =
      f * normPdf((Math.log(f / k) + (vol * vol * t) / 2) / (vol * Math.sqrt(t))) * Math.sqrt(t);
    const next = vega > 0 ? vol - diff / vega : NaN;
    // Newton inside the bracket, else bisect.
    vol = next > lo && next < hi ? next : (lo + hi) / 2;
  }
  return null;
}

/**
 * IV and greeks of an option at `price` (its mark): exact forward and
 * strike, time to expiry in simulated nanoseconds; `null` when expired or
 * the price has no volatility.
 */
export function derive(
  forward: Exact,
  strike: Exact,
  price: Exact,
  nsToExpiry: bigint,
  call: boolean,
): Derived | null {
  if (nsToExpiry <= 0n) return null;
  const i: Inputs = { f: num(forward), k: num(strike), t: Number(nsToExpiry) / NS_PER_YEAR, call };
  const vol = impliedVol(i, num(price));
  return vol === null ? null : greeks(i, vol);
}

/**
 * Greeks of an option at the volatility `vol` (a fraction a year), not
 * solved from a price: the smile's model values (greeks.ts). `null` when
 * expired or `vol` is not positive.
 */
export function deriveAtVol(
  forward: Exact,
  strike: Exact,
  vol: number,
  nsToExpiry: bigint,
  call: boolean,
): Derived | null {
  if (nsToExpiry <= 0n || !(vol > 0)) return null;
  const i: Inputs = { f: num(forward), k: num(strike), t: Number(nsToExpiry) / NS_PER_YEAR, call };
  if (!(i.f > 0 && i.k > 0)) return null;
  return greeks(i, vol);
}
