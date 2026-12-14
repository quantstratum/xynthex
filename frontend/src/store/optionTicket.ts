// An option order's figures at expiry, exact from the price and the strike:
// the premium, the maximum loss of the side, and the break-even underlying.

import { exact, exactAdd, exactInt, exactMul, exactSub, type Exact } from '../units';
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

export function optionPreview(
  i: Instrument,
  side: 'buy' | 'sell',
  ticks: bigint,
  lots: bigint,
): OptionPreview {
  const premium = notional(ticks, lots, i);
  const price = exactMul(exactInt(ticks), exact(i.tick));
  const call = i.putCall === 'Call';
  const strike = exact(i.strike);
  const breakEven = call ? exactAdd(strike, price) : exactSub(strike, price);
  let maxLoss: Exact | null;
  if (side === 'buy') maxLoss = premium;
  else if (call) maxLoss = null;
  else {
    // A short put loses the strike less the premium, per unit, at zero.
    const size = exactMul(exactMul(exactInt(lots), exact(i.lot)), exact(i.contractSize));
    maxLoss = exactSub(exactMul(strike, size), premium);
  }
  return { premium, maxLoss, breakEven };
}

/** The ticket's short name of an option: `1000-C` from `XYZ-20270129-1000-C`. */
export const optionShortName = (symbol: string): string => symbol.split('-').slice(-2).join('-');
