// A position closed by its instrument's expiry (XM8-18), in plain words:
// "XYZ-…-1000-C expired: settled long 10.00 at 1,010.00, +100.00 USDC".
import type { MarketStore } from '../store/market';
import {
  priceDecimals,
  quantaExact,
  showPublished,
  showQuantity,
  showSignedMoney,
  type PositionLots,
} from '../units';
import type { SettledRow } from '../wire/orders';

const money = (cash: bigint, decimals: number | null): string =>
  decimals === null ? cash.toString() : showSignedMoney(quantaExact(cash, decimals));

export function settledText(
  market: MarketStore,
  s: SettledRow,
  /** The run's cash decimals; `null` before the session says them. */
  decimals: number | null,
): string {
  const i = market.instrument(s.instrument);
  const lots: bigint = s.lots;
  const size = (lots < 0n ? -lots : lots) as PositionLots;
  const side = lots < 0n ? 'short' : 'long';
  const name = i?.symbol ?? `instrument ${String(s.instrument)}`;
  const qty = i === undefined ? `${size.toString()} lots` : showQuantity(size, i.lot);
  const price = i === undefined ? s.price : showPublished(s.price, priceDecimals(i.tick));
  return `${name} expired: settled ${side} ${qty} at ${price}, ${money(s.cash, decimals)} USDC`;
}

/** The settlements grouped by expiry (`seq`), newest first, each group's rows as the list gives them. */
export function byExpiry(list: readonly SettledRow[]): readonly (readonly SettledRow[])[] {
  const groups = new Map<bigint, SettledRow[]>();
  for (const s of list) {
    const g = groups.get(s.seq);
    if (g === undefined) groups.set(s.seq, [s]);
    else g.push(s);
  }
  return [...groups.values()];
}

/** One line for an expiry that settled several positions: their count and the total cash. */
export function settledTotal(rows: readonly SettledRow[], decimals: number | null): string {
  const total = rows.reduce((a, s) => a + s.cash, 0n);
  return `${String(rows.length)} positions expired and settled: ${money(total, decimals)} USDC in all`;
}
