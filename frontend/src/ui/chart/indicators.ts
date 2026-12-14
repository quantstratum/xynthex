// Chart indicators (XM8-02): pure functions on chart geometry (`number`),
// never on shown or sent values. Each returns one entry per input, `null`
// where the indicator is not defined yet.

export type Line = (number | null)[];

/** Simple moving average over `n`. */
export function sma(values: readonly number[], n: number): Line {
  const out: Line = [];
  let sum = 0;
  for (let i = 0; i < values.length; i++) {
    sum += values[i] as number;
    if (i >= n) sum -= values[i - n] as number;
    out.push(i >= n - 1 ? sum / n : null);
  }
  return out;
}

/** Exponential moving average over `n`, seeded with the SMA of the first `n`. */
export function ema(values: readonly (number | null)[], n: number): Line {
  const out: Line = [];
  const k = 2 / (n + 1);
  let prev: number | null = null;
  let seed = 0;
  let count = 0;
  for (const v of values) {
    if (v === null) {
      out.push(null);
      continue;
    }
    if (prev === null) {
      seed += v;
      count += 1;
      if (count === n) prev = seed / n;
      out.push(prev);
      continue;
    }
    prev = v * k + prev * (1 - k);
    out.push(prev);
  }
  return out;
}

export interface Bands {
  readonly mid: Line;
  readonly upper: Line;
  readonly lower: Line;
}

/** Bollinger bands: SMA over `n` plus and minus `k` population deviations. */
export function bollinger(values: readonly number[], n: number, k: number): Bands {
  const mid = sma(values, n);
  const upper: Line = [];
  const lower: Line = [];
  for (let i = 0; i < values.length; i++) {
    const m = mid[i] ?? null;
    if (m === null) {
      upper.push(null);
      lower.push(null);
      continue;
    }
    let s = 0;
    for (let j = i - n + 1; j <= i; j++) s += ((values[j] as number) - m) ** 2;
    const d = Math.sqrt(s / n);
    upper.push(m + k * d);
    lower.push(m - k * d);
  }
  return { mid, upper, lower };
}

/** Wilder's RSI over `n`; defined from index `n`. */
export function rsi(values: readonly number[], n: number): Line {
  const out: Line = values.map(() => null);
  if (values.length <= n) return out;
  let gain = 0;
  let loss = 0;
  for (let i = 1; i <= n; i++) {
    const d = (values[i] as number) - (values[i - 1] as number);
    if (d > 0) gain += d;
    else loss -= d;
  }
  gain /= n;
  loss /= n;
  const value = (): number =>
    loss === 0 ? (gain === 0 ? 50 : 100) : 100 - 100 / (1 + gain / loss);
  out[n] = value();
  for (let i = n + 1; i < values.length; i++) {
    const d = (values[i] as number) - (values[i - 1] as number);
    gain = (gain * (n - 1) + (d > 0 ? d : 0)) / n;
    loss = (loss * (n - 1) + (d < 0 ? -d : 0)) / n;
    out[i] = value();
  }
  return out;
}

export interface Macd {
  readonly macd: Line;
  readonly signal: Line;
  readonly histogram: Line;
}

/** MACD: EMA(fast) minus EMA(slow), its EMA(signal), and their difference. */
export function macd(values: readonly number[], fast = 12, slow = 26, signalN = 9): Macd {
  const f = ema(values, fast);
  const s = ema(values, slow);
  const line: Line = f.map((v, i) => {
    const w = s[i] ?? null;
    return v === null || w === null ? null : v - w;
  });
  const signal = ema(line, signalN);
  const histogram: Line = line.map((v, i) => {
    const w = signal[i] ?? null;
    return v === null || w === null ? null : v - w;
  });
  return { macd: line, signal, histogram };
}

/**
 * Cumulative VWAP from per bar sums of price times volume and volume,
 * starting from the sums of the trades before the first bar.
 */
export function vwap(
  pq: readonly number[],
  volume: readonly number[],
  seed: { readonly pq: number; readonly volume: number } = { pq: 0, volume: 0 },
): Line {
  const out: Line = [];
  let p = seed.pq;
  let v = seed.volume;
  for (let i = 0; i < pq.length; i++) {
    p += pq[i] as number;
    v += volume[i] as number;
    out.push(v === 0 ? null : p / v);
  }
  return out;
}
