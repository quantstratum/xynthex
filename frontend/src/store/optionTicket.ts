// An option order's figures at expiry, exact from the price and the strike:
// the premium, the maximum loss of the side, and the break-even underlying.

import {
  decimalsOf,
  exact,
  exactAdd,
  exactDiv,
  exactInt,
  exactMul,
  exactSub,
  formatExpiryBrief,
  type Exact,
} from '../units';
import type { Instrument } from './market';
import { notional } from './pnl';

export interface OptionPreview {
  /** Premium paid (a buy) or received (a sell), in the quote. */
  readonly premium: Exact;
  /** The most the side can lose at expiry; `null` when unbounded (a short call). */
  readonly maxLoss: Exact | null;
  /** The underlying price at expiry where the position breaks even. */
  readonly breakEven: Exact;
}

/** The quantity in units of the underlying: lots times the lot and the contract size. */
const sizeOf = (i: Instrument, lots: bigint): Exact =>
  exactMul(exactMul(exactInt(lots), exact(i.lot)), exact(i.contractSize));

function previewAt(
  i: Instrument,
  side: 'buy' | 'sell',
  premium: Exact,
  price: Exact,
  lots: bigint,
): OptionPreview {
  const call = i.putCall === 'Call';
  const strike = exact(i.strike);
  const breakEven = call ? exactAdd(strike, price) : exactSub(strike, price);
  let maxLoss: Exact | null;
  if (side === 'buy') maxLoss = premium;
  else if (call) maxLoss = null;
  // A short put loses the strike less the premium, per unit, at zero.
  else maxLoss = exactSub(exactMul(strike, sizeOf(i, lots)), premium);
  return { premium, maxLoss, breakEven };
}

export function optionPreview(
  i: Instrument,
  side: 'buy' | 'sell',
  ticks: bigint,
  lots: bigint,
): OptionPreview {
  const price = exactMul(exactInt(ticks), exact(i.tick));
  return previewAt(i, side, notional(ticks, lots, i), price, lots);
}

/**
 * As `optionPreview` for a market order's premium walked through the book
 * (QA 81): the price is the premium's average per unit of the underlying,
 * four decimals past the tick's; `null` for no quantity.
 */
export function optionPreviewOfPremium(
  i: Instrument,
  side: 'buy' | 'sell',
  premium: Exact,
  lots: bigint,
): OptionPreview | null {
  const price = exactDiv(premium, sizeOf(i, lots), decimalsOf(i.tick) + 4);
  return price === null ? null : previewAt(i, side, premium, price, lots);
}

/**
 * The lots of an order that open a position, past the `held` lots (signed)
 * its side closes first; none for an order that only closes. Its max loss
 * and break-even are for these (QA N166).
 */
export function openingLots(
  side: 'buy' | 'sell',
  lots: bigint,
  held: bigint,
  closesOnly: boolean,
): bigint {
  if (closesOnly) return 0n;
  const closable = side === 'buy' ? -held : held;
  if (closable <= 0n) return lots;
  return lots > closable ? lots - closable : 0n;
}

/**
 * A dated contract without its underlying, as its short name ends:
 * `29 Jan 1000-C` for an option, `25 Jun` for a future (QA N129, N130);
 * `null` for the spot book and the perpetual.
 */
export function contractBrief(
  i: Pick<Instrument, 'kind' | 'symbol' | 'expiry'>,
  now: bigint | null,
): string | null {
  const day = i.kind === 'Option' || i.kind === 'Future' ? formatExpiryBrief(i.expiry, now) : null;
  return i.kind === 'Option' ? `${day ?? ''} ${i.symbol.split('-').slice(-2).join('-')}` : day;
}
