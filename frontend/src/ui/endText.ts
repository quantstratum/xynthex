// How an order ended, in plain words, for Order history and the ticket's
// notes. The report's own name goes to the title: support and the docs use it.

import type { HistoryEntry } from '../store/account';
import type { CancelReason } from '../wire/orders';
import { rejectText } from './rejects';

/** After "cancelled · " or "cancelled: ". */
export const CANCEL_TEXT: Readonly<Record<CancelReason, string>> = {
  requested: 'on request',
  iocRemainder: 'the rest could not trade at once',
  engineAbort: 'the book stopped it after some fills',
  residualRefused: 'the book refused the rest after some fills',
  selfTradePrevention: 'it would trade with your own order',
  // A cancel of all, or a halt of the instrument: the report does not say which.
  massCancel: 'with all your orders there, on request or by a halt',
  liquidation: 'your account is in liquidation',
  autoDeleverage: 'auto-deleveraging (ADL) closed your position',
  replaceRejected: 'the book refused its Modify',
  sessionClose: 'its order session closed',
  // The position no longer covers it, or the account may only reduce risk.
  reduceOnly: 'it would no longer reduce your position or your risk',
  expired: 'the instrument expired',
  priceBand: 'the rest was outside the allowed price range',
};

/** Why an order was cancelled, in words; a reason this client does not know, as it came. */
export const cancelReasonText = (raw: string): string =>
  // Own keys only: a wire value such as `constructor` is not a reason.
  Object.hasOwn(CANCEL_TEXT, raw) ? CANCEL_TEXT[raw as CancelReason] : raw;

/** Why an ended order ended, and the report's name for it when the words are ours. */
export function endReason(h: Pick<HistoryEntry, 'status' | 'reason'>): {
  readonly text: string;
  readonly code: string | null;
} | null {
  if (h.reason === null) return null;
  if (h.status === 'rejected') return rejectText(h.reason);
  const text = cancelReasonText(h.reason);
  return { text, code: text === h.reason ? null : h.reason };
}
