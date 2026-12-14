import type { Instrument } from '../store/market';
import type { PublishedDecimal } from '../units';

export interface ChainRow {
  readonly strike: PublishedDecimal;
  readonly call: Instrument | null;
  readonly put: Instrument | null;
}

/** The options of one expiry, one row per strike, in strike order. */
export function chainRows(instruments: readonly Instrument[], expiry: bigint): ChainRow[] {
  const rows: { strike: PublishedDecimal; call: Instrument | null; put: Instrument | null }[] = [];
  // `instruments` is in ECON 3.1 order: by expiry, strike, call before put.
  for (const i of instruments) {
    if (i.kind !== 'Option' || i.expiry !== expiry) continue;
    let row = rows[rows.length - 1];
    if (row?.strike !== i.strike) {
      row = { strike: i.strike, call: null, put: null };
      rows.push(row);
    }
    if (i.putCall === 'Call') row.call = i;
    else if (i.putCall === 'Put') row.put = i;
  }
  return rows;
}

/** The option expiries listed, in order. */
export function optionExpiries(instruments: readonly Instrument[]): bigint[] {
  const out: bigint[] = [];
  for (const i of instruments) {
    if (i.kind === 'Option' && out[out.length - 1] !== i.expiry) out.push(i.expiry);
  }
  return out;
}
