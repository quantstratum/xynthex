// The portfolio's summary figures from the collateral view: exact ratios of
// quanta (cash units at the run's decimals), never floats.

import {
  exactInt,
  exactMul,
  exactSign,
  exactSub,
  formatExact,
  ratioOf,
  type Exact,
} from '../units';
import type { CollateralView } from '../wire/orders';

/**
 * Margin health zones on collateral / maintenance margin, the venue's own
 * test (ECON 11.4): an account is due when `collateral < mm`, `cash < 0`
 * or `equity < 0`. Equity is not the measure: XYZ and long option marks
 * count in it but give no collateral credit. A warning under 2×.
 */
export type Health = 'liquidation' | 'warning' | 'healthy' | 'none';

/** Collateral / MM to two decimals, and its zone; `none` with no maintenance margin and nothing due. */
export function marginHealth(c: CollateralView): { ratio: Exact | null; zone: Health } {
  const due = c.cash < 0n || c.equity < 0n;
  if (c.mm <= 0n) return { ratio: null, zone: due ? 'liquidation' : 'none' };
  const ratio = ratioOf(c.collateral, c.mm, 1n, 2);
  if (due || c.collateral < c.mm) return { ratio, zone: 'liquidation' };
  if (c.collateral - c.mm < c.mm) return { ratio, zone: 'warning' };
  return { ratio, zone: 'healthy' };
}

/** `part` as a percent of the collateral, to one decimal, or null with no collateral. */
export const percentOfCollateral = (part: bigint, c: CollateralView): Exact | null =>
  c.collateral <= 0n ? null : ratioOf(part, c.collateral, 100n, 1);

/** Collateral less initial margin: what new orders can still use. */
export const available = (c: CollateralView): bigint => c.collateral - c.im;

/** Equity change since the first view seen, absolute (quanta) and as a percent (two decimals). */
export function equityChange(
  history: readonly { readonly equity: bigint }[],
): { delta: bigint; percent: Exact | null } | null {
  const first = history[0];
  const last = history[history.length - 1];
  if (first === undefined || last === undefined) return null;
  const delta = last.equity - first.equity;
  return { delta, percent: first.equity === 0n ? null : ratioOf(delta, first.equity, 100n, 2) };
}

/**
 * An equity change's percent as shown: two decimals, signed from the change
 * itself (never "+" on a loss), and "<0.01%" when a non-zero change rounds
 * to 0.00.
 */
export function showChangePercent(delta: bigint, percent: Exact): string {
  if (delta === 0n) return '0.00%';
  const sign = delta < 0n ? '-' : '+';
  if (exactSign(percent) === 0) return `${sign}<0.01%`;
  const t = formatExact(percent);
  return `${sign}${t.startsWith('-') ? t.slice(1) : t}%`;
}

/** Where the marker sits on the health bar (0 to 100), the bar spanning 0× to 4× and beyond. */
export function healthPosition(ratio: Exact | null): Exact {
  if (ratio === null) return exactInt(100n);
  // A negative collateral sits at the left end, not before it.
  if (exactSign(ratio) <= 0) return exactInt(0n);
  const over = exactSub(ratio, exactInt(4n));
  if (exactSign(over) >= 0) return exactInt(100n);
  // ratio / 4 * 100 = ratio * 25
  return exactMul(ratio, exactInt(25n));
}
