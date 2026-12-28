// `GET /api/v1/reference` (gateway.md 13.8.3): the settlement price of
// every expiry settled in the run. The WebSocket's reference snapshot has
// none, so a page opened after an expiry reads them here (QA N158).
import { publishedFromWire, u64FromWire } from '../units';
import type { PublishedDecimal } from '../units';

/** The settled expiries of a reference answer, or `null` when it is not one. */
export function decodeSettlements(
  v: unknown,
): readonly { readonly expiry: bigint; readonly price: PublishedDecimal }[] | null {
  if (typeof v !== 'object' || v === null || !('settlements' in v)) return null;
  const rows: unknown = v.settlements;
  if (!Array.isArray(rows)) return null;
  try {
    return rows.map((r: unknown) => {
      if (typeof r !== 'object' || r === null || !('expiry' in r) || !('price' in r))
        throw new Error('not a settlement');
      if (typeof r.expiry !== 'string' || typeof r.price !== 'string')
        throw new Error('not a settlement');
      return { expiry: u64FromWire(r.expiry), price: publishedFromWire(r.price) };
    });
  } catch {
    return null;
  }
}
