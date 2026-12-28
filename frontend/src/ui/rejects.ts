// A reject's S1 reason (gateway.md 12.1) in plain words, with a short hint.
// The raw name stays beside it (support and the docs use it); a reason this
// client does not know is shown as it came. No client-side margin estimate:
// the live gate applies the scenario margin rule, which the client cannot
// reproduce.

import type { Reason } from '../wire/orders';

export const REASON_TEXT: Readonly<Record<Reason, string>> = {
  UnknownInstrument: 'This instrument is not listed in this run',
  NotActive: 'This instrument is not trading now (halted, closed or expired)',
  DuplicateClOrdId: 'An order with this ClOrdId already exists; send it again',
  QuantityOutOfRange: 'The quantity is outside the instrument’s min and max',
  ZeroPrice: 'The price must be above 0',
  ZeroQuantity: 'The quantity must be at least one lot',
  RateLimited: 'Too many orders too fast; wait a moment and send again',
  InsufficientCollateral:
    'Not enough collateral for this order if fully filled; reduce the size or close positions',
  AdmissionOther: 'The venue refused the order',
  NoOppositePrice: 'No price on the other side for a market order; use a limit order',
  CollarOverflow: 'The protection limit of this market order is out of range; use a limit order',
  OrderIdExhausted: 'The venue cannot take more orders in this run',
  BookRefused: 'The book refused the order',
  PriceBand: 'The price is outside this instrument’s allowed price range',
  LeafRefused: 'The instrument refused the order',
  UnknownOrder: 'The order is no longer open (filled or cancelled)',
  NotOwner: 'The order belongs to another session or account',
  SessionNotOpen: 'The order session is not open; open it and send again',
  SessionAccountMismatch: 'The order names another account than the session',
  IngressFull: 'The gateway is busy; send again in a moment',
  SessionLimit: 'The account has too many sessions open; close one in another tab',
  InvalidClOrdId: 'The ClOrdId is not valid',
  InvalidPrice: 'The price is out of range or malformed',
  InvalidQuantity: 'The quantity is out of range or malformed',
  UnknownOrderRef: 'The order referred to is unknown',
  Unsupported: 'The gateway does not support this request',
  RunEnded: 'The run has ended; orders open again with the next run',
  NotLoggedOn: 'Not logged on; connect again',
  NotAuthorized: 'This token is not allowed to do that',
  UnknownAccount: 'This account is not one of the venue’s',
  NotExternal: 'This account cannot trade from outside the venue',
  ReduceOnly:
    'The account is below maintenance or in liquidation and may only reduce its risk; close or reduce positions',
  PostOnlyWouldCross:
    'A post only order would have traded at once; it was not sent to the book. Move the price away from the other side',
  ReduceOnlyWouldIncrease:
    'Reduce only: check the side, and that your reduce only orders together are within the position',
  UnknownPosition: 'The account holds no such position',
  PositionSide:
    'The order does not match the account’s position mode: in hedge mode it names long or short, in one way mode neither',
  InvalidDisplayQty:
    'An iceberg order shows at most its quantity and at least a hundredth of it, and only a GTC limit order can hide a part',
};

/** The plain text of a known reject reason, for a title; `undefined` for an unknown one. */
export function rejectTitle(raw: string): string | undefined {
  const r = rejectText(raw);
  return r.code === null ? undefined : r.text;
}

/** A sub-reason with its own hint, by the full `Name (sub)` text. */
const SUB_TEXT: Readonly<Record<string, string>> = {
  'BookRefused (RiskPriceBand)': 'The price is too far from the market; move it closer',
  // A market order on an empty side, a fill or kill that cannot fill whole,
  // or an immediate or cancel that fills nothing (the book's matching).
  'BookRefused (InsufficientLiquidity)':
    'Not enough resting liquidity to fill it now; try a smaller size or a limit order that can rest',
  // The venue stops an order that would trade with one of its own account.
  'BookRefused (SelfTradePrevention)':
    'It would trade with your own order; cancel or move that one first',
};

/**
 * A rejection as the ticket says it: the plain text, and the raw reason
 * (`BookRefused (InsufficientLiquidity)`) as secondary text, or `null`
 * when the reason is unknown and is the text itself.
 */
export function rejectText(raw: string): { readonly text: string; readonly code: string | null } {
  if (raw.trim() === '') return { text: raw, code: null };
  const name = raw.split(' (')[0] ?? raw;
  // Own keys only: an unknown wire value such as `constructor` is not a reason.
  const plain = Object.hasOwn(SUB_TEXT, raw)
    ? SUB_TEXT[raw]
    : Object.hasOwn(REASON_TEXT, name)
      ? REASON_TEXT[name as Reason]
      : undefined;
  if (plain === undefined) return { text: raw, code: null };
  return { text: plain, code: raw };
}

/**
 * A rejection on one line, as the ticket words it: the plain sentence and,
 * for a known reason, the raw name after it ("The price is too far from the
 * market; move it closer · BookRefused (RiskPriceBand)").
 */
export function rejectLine(raw: string, detail = ''): string {
  // A report's text that names a sub-reason ("RiskPriceBand") belongs with
  // the reason, as the ticket shows it: "BookRefused (RiskPriceBand)".
  if (/^[A-Za-z]+$/.test(detail) && Object.hasOwn(SUB_TEXT, `${raw} (${detail})`)) {
    return rejectLine(`${raw} (${detail})`);
  }
  const { text, code } = rejectText(raw);
  const line = code === null ? text : `${text} · ${code}`;
  // Any other text is the report's own words: kept after the line, the same
  // in every view.
  return detail === '' ? line : `${line} (${detail})`;
}
