import type { Instrument } from '../store/market';
import { formatSimTime } from '../units';

export type NavRow =
  | { readonly kind: 'header'; readonly label: string; readonly count: number }
  | { readonly kind: 'instrument'; readonly instrument: Instrument };

function product(i: Instrument): string {
  if (typeof i.kind !== 'string') return `Other (${i.kind.unknown})`;
  if (i.kind === 'Option') {
    // Grouped by the definition's expiry, never by parsing the symbol.
    // `Options · 2027-03-26`: the expiry as a date, not `20270326`.
    return `Options · ${formatSimTime(i.expiry).slice(0, 10)}`;
  }
  return { Spot: 'Spot', Future: 'Futures', Perpetual: 'Perpetual' }[i.kind];
}

/**
 * Every listed instrument, grouped by product, with one header per group;
 * with `query`, only the symbols that contain it (any case).
 */
export function navigatorRows(instruments: readonly Instrument[], query = ''): NavRow[] {
  const rows: NavRow[] = [];
  const q = query.trim().toUpperCase();
  let current: { label: string; start: number } | null = null;
  for (const i of instruments) {
    if (q !== '' && !i.symbol.toUpperCase().includes(q)) continue;
    const label = product(i);
    if (!current || current.label !== label) {
      current = { label, start: rows.length };
      rows.push({ kind: 'header', label, count: 0 });
    }
    rows.push({ kind: 'instrument', instrument: i });
    const header = rows[current.start];
    if (header?.kind === 'header') rows[current.start] = { ...header, count: header.count + 1 };
  }
  return rows;
}
