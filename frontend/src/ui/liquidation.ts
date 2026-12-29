// A liquidation and its ADL closes in words, the same on Trade, in the
// Portfolio's Margin health and in its events: never the raw enum names.

import type { AdlView, LiquidationView } from '../store/account';
import type { Instrument } from '../store/market';
import { quantaExact, showQuantity, showSignedMoney, type Lots } from '../units';
import type { Outcome } from '../wire/orders';

const OUTCOME: Record<Outcome, string> = {
  none: '',
  recovered: 'the account is healthy again',
  open: 'the account is still below maintenance; the venue tries again at the next mark',
  uncovered: 'the shortfall could not be covered',
  planUnavailable:
    'the venue has no plan for option positions yet; it tries again at the next mark',
  closedCovered: 'the positions were closed and the insurance fund covered the loss',
  closedByAdl: 'the positions were closed by auto-deleveraging (ADL)',
};

/** An outcome as a sentence part ("" for none). */
export function outcomeText(o: LiquidationView['outcome']): string {
  if (typeof o !== 'string') return `outcome unknown (${o.unknown})`;
  return OUTCOME[o];
}

/** "Liquidation started" or "Liquidation ended: the account is healthy again". */
export function liquidationText(liq: LiquidationView | null): string {
  if (liq === null) return 'Not in liquidation';
  // A pass left work: the venue is still on it (QA N35).
  if (liq.state === 'started' && liq.outcome !== 'none') {
    return `In liquidation: ${outcomeText(liq.outcome)}`;
  }
  const state =
    liq.state === 'started'
      ? 'Liquidation started'
      : liq.state === 'ended'
        ? 'Liquidation ended'
        : `Liquidation ${liq.state.unknown}`;
  const o = outcomeText(liq.outcome);
  return o === '' ? state : `${state}: ${o}`;
}

/** The title of an order or a fill the venue made in a liquidation (QA N162). */
export const LIQUIDATION_ORDER_TITLE = 'Sent by the venue to liquidate this account';

/**
 * The notice above the positions when the account has a liquidation this
 * run, or `null` (feat/liquidation-impact): the live market liquidates, so
 * a position that went away under the trader is explained where it was.
 */
export function liquidationNotice(liq: LiquidationView | null): string | null {
  if (liq === null) return null;
  const o = outcomeText(liq.outcome);
  if (liq.state === 'started') {
    const last = o === '' ? '' : ` Its last try could not finish: ${o}.`;
    return `Your account is in liquidation: it is below maintenance margin, so the venue sells its XYZ and then closes its positions, at the market, until it is healthy again.${last} Its fills are in Account events.`;
  }
  return `A liquidation of your account ended${o === '' ? '' : `: ${o}`}. Its fills are in Account events.`;
}

/**
 * An ADL close, what it closed: "2.00 of a short XYZ-PERP position at the
 * mark, cash +2,018.76 USDC; 1.00 left". The report's `side` is the side of
 * the position before the close (buy: a long), and `position` what is left.
 */
export function adlText(x: AdlView, i: Instrument | undefined, decimals: number | null): string {
  const was =
    x.side === 'buy' ? 'a long' : x.side === 'sell' ? 'a short' : `an unknown ${x.side.unknown}`;
  const lots = (v: bigint) => (i ? showQuantity(v as Lots, i.lot) : v.toString());
  const cash =
    decimals === null ? x.cash.toString() : showSignedMoney(quantaExact(x.cash, decimals));
  const left = x.position < 0n ? -x.position : x.position;
  return `${lots(x.lots)} of ${was} ${i?.symbol ?? String(x.instrument)} position${x.atMark ? ' at the mark' : ''}, cash ${cash} USDC${left === 0n ? '' : x.positionSide === undefined ? `; ${lots(left)} left` : `; net ${x.position > 0n ? 'long' : 'short'} ${lots(left)} left`}`;
}
