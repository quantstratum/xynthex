// One wording for a price or quantity field wherever it is typed (QA 77):
// the ticket, inline Modify and TP/SL read the text with the same checks
// (a plain decimal, its sign, the tick or the lot) and say the same
// sentence for the same problem.
import type { Instrument } from '../store/market';
import {
  formatPublished,
  parsePrice,
  parseQuantity,
  plainDecimal,
  QuantityTooLarge,
  textSign,
  UnitsError,
} from '../units';
import { type DustContext, sizeProblem, sizeRange } from './sizeLimits';

/** Why `parseQuantity` refused a quantity: past the size limits by far, else off the lot. */
export const lotsProblem = (i: Instrument, e: UnitsError): string =>
  e instanceof QuantityTooLarge
    ? sizeRange(i)
    : `Quantity must be a multiple of the lot ${formatPublished(i.lot)}`;

/**
 * Why a quantity's text is not a quantity of `i`, or `null` once it is
 * one: not a number, 0 or below, off the lot, or more lots than the wire
 * carries (any other size passes). Blank is the
 * caller's (a prompt, or no leg).
 */
export function qtyShapeProblem(i: Instrument, qty: string): string | null {
  if (plainDecimal(qty) === null) return 'Quantity is not a number';
  // The sign first: 0 or below is a multiple of any lot.
  const qtySign = textSign(qty);
  if (qtySign !== null && qtySign <= 0) {
    return `Quantity must be at least one lot (${formatPublished(i.lot)})`;
  }
  try {
    parseQuantity(qty, i.lot);
  } catch (e) {
    if (e instanceof UnitsError) return lotsProblem(i, e);
    throw e;
  }
  return null;
}

/** The ticket's quantity check: blank, its shape, the size limits, a spot sell's balance. */
export function qtyProblem(
  i: Instrument,
  qty: string,
  balance: { readonly lots: bigint; readonly text: string } | null,
  dust: DustContext | null = null,
): string | null {
  if (qty.trim() === '') return 'Enter a quantity';
  const shape = qtyShapeProblem(i, qty);
  if (shape !== null) return shape;
  const lots = parseQuantity(qty, i.lot);
  const size = sizeProblem(i, lots, dust);
  if (size !== null) return size;
  if (balance !== null && lots > balance.lots) {
    return `Quantity is above your balance of ${balance.text}`;
  }
  return null;
}

/**
 * Why a take profit and stop loss pair has nothing to place, or `null`:
 * both levels blank (QA 78). A blank level is no leg; one is enough.
 */
export function tpSlLevelsProblem(tp: string, sl: string): string | null {
  return tp.trim() === '' && sl.trim() === '' ? 'Set a take profit or a stop loss' : null;
}

/** The ticket's price check: blank, not a number, 0 or below, or off the tick. */
export function priceProblem(i: Instrument, price: string): string | null {
  if (price.trim() === '') return 'Enter a price';
  if (plainDecimal(price) === null) return 'Price is not a number';
  const priceSign = textSign(price);
  if (priceSign !== null && priceSign <= 0) return 'Price must be above 0';
  try {
    if (parsePrice(price, i.tick) <= 0n) return 'Price must be above 0';
  } catch (e) {
    if (e instanceof UnitsError)
      return `Price must be a multiple of the tick ${formatPublished(i.tick)}`;
    throw e;
  }
  return null;
}
