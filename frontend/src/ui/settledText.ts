// A position closed by its instrument's expiry (XM8-18), in plain words:
// "XYZ-…-1000-C expired: settled long 10.00 at 1,010.00, +100.00 USDC".
// One carried from the previous run and settled at the run change (ADR
// 0026): "XYZ-…-1000-C expired between runs: settled long 3 lots at
// 1010.3 at the run change, +1.03 USDC".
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
  if (s.atRunStart !== undefined) {
    // This run does not list it: its symbol and lots as the wire gives them.
    const lots: bigint = s.lots;
    const side = lots < 0n ? 'short' : 'long';
    const size = (lots < 0n ? -lots : lots).toString();
    return `${s.atRunStart} expired between runs: settled ${side} ${size} lots at ${s.price} at the run change, ${money(s.cash, decimals)} USDC`;
  }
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
  const how = rows.every((s) => s.atRunStart !== undefined)
    ? 'settled at the run change'
    : 'expired and settled';
  return `${String(rows.length)} positions ${how}: ${money(total, decimals)} USDC in all`;
}

/** The settlements made at the run change (ADR 0026), of the run's list. */
export const settledAtRunStart = (list: readonly SettledRow[]): number =>
  list.filter((s) => s.atRunStart !== undefined).length;

/** The key of a settlement row: its expiry input, instrument and leg, or its symbol at the run change. */
export const settledKey = (s: SettledRow): string =>
  `${s.seq.toString()}:${s.atRunStart ?? String(s.instrument)}:${s.positionSide ?? ''}`;
