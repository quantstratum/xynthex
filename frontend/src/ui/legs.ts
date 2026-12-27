// A hedged account's legs (ADR 0028): in each derivative a long and a short
// at once. An order names its leg; with its side, that opens or closes it.
import type { AccountStore } from '../store/account';
import type { Instrument } from '../store/market';
import type { OrderSide, PositionSide, PositionView } from '../wire/orders';

export type Effect = 'open' | 'close';

/** A leg an order closes, and whether the order can rest. */
export interface LegClose {
  readonly leg: PositionSide;
  readonly rests: boolean;
}

/** The leg an order of `side` opens or closes. */
export const legFor = (side: OrderSide, effect: Effect): PositionSide =>
  (side === 'buy') === (effect === 'open') ? 'long' : 'short';

/** Whether an order of `side` closes `leg`. */
export const closesLeg = (side: unknown, leg: PositionSide): boolean =>
  side === (leg === 'long' ? 'sell' : 'buy');

/** "open long" or "close short": what an order that names a leg does. */
export const legText = (side: unknown, leg: PositionSide): string =>
  `${closesLeg(side, leg) ? 'close' : 'open'} ${leg}`;

/** Whether an order on `i` names a leg: a derivative of a hedged account (spot has none). */
export const namesLeg = (account: AccountStore, i: Pick<Instrument, 'kind'>): boolean =>
  account.positionMode() === 'hedge' && i.kind !== 'Spot';

/** A position row's key: the instrument, and the leg when it is one. */
export const rowKey = (p: Pick<PositionView, 'instrument' | 'positionSide'>): string =>
  p.positionSide === undefined ? String(p.instrument) : `${String(p.instrument)}:${p.positionSide}`;

/** "XYZ-PERP", or "XYZ-PERP long" for a leg's row. */
export const rowName = (symbol: string, leg: PositionSide | undefined): string =>
  leg === undefined ? symbol : `${symbol} ${leg}`;

/**
 * What an order may still close of `leg`, in lots: its size; for one that
 * can rest, less the resting orders that close it (the venue refuses a
 * resting close past that).
 */
export function closable(
  account: AccountStore,
  instrument: number,
  leg: PositionSide,
  rests: boolean,
): bigint {
  const held = account.legLots(instrument, leg);
  const size = held < 0n ? -held : held;
  if (!rests) return size;
  const left = account
    .openOrders()
    .filter((o) => o.instrument === instrument && o.positionSide === leg && closesLeg(o.side, leg))
    .reduce((a, o) => a - o.leaves, size);
  return left > 0n ? left : 0n;
}
