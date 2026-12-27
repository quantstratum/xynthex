// Trigger reports in plain words (XM8-15b): the reasons of a rejected
// placement and of a cancel, and a trigger named by what it does.
import type { TriggerShape } from '../store/account';
import type { Instrument, MarketStore } from '../store/market';
import { showPrice } from '../units';
import { closesLeg, legText, rowName } from './legs';
import { triggerOp } from './StopTab';

const REJECTED: Record<string, string> = {
  unknownAccount: 'the account is not known to the venue',
  unknownInstrument: 'the instrument is not listed',
  invalid: 'the trigger is not valid (level, quantity, price or time in force)',
  duplicateClOrdId: 'its client id was already used',
  unknownTrigger: 'no such trigger is open',
  notOwner: 'it belongs to another order session',
  session: 'no order session is open',
  quantityOutOfRange: "the quantity is outside the instrument's min and max order size",
  positionSide:
    'it does not match the position mode: in hedge mode it names long or short, in one way mode neither',
  // The gateway's own, before the venue.
  InvalidPrice: 'the price is not valid',
  InvalidQuantity: 'the quantity is not valid',
  InvalidClOrdId: 'its client id is not valid',
  Unsupported: 'the venue does not take this kind of trigger',
};

const CANCELLED: Record<string, string> = {
  requested: 'cancelled on request',
  liquidation: 'cancelled by the liquidation',
  reduceOnly: 'cancelled: reduce only, and no position is left to reduce',
  oco: 'cancelled: the other leg of its pair fired',
  expired: 'cancelled: the instrument expired',
  sessionClosed: 'cancelled when its order session closed',
};

/** Why a trigger placement or cancel was refused, in plain words. */
export function rejectText(reason: string): string {
  return REJECTED[reason] ?? `refused (${reason})`;
}

/** Why the venue cancelled a trigger, in plain words. */
export function cancelText(reason: string): string {
  return CANCELLED[reason] ?? `cancelled (${reason})`;
}

const name = (v: string | { readonly unknown: string }): string =>
  typeof v === 'string' ? v : `unknown ${v.unknown}`;

/** A trigger by instrument, side and level: "XYZ-PERP sell, mark ≤ 900.0". */
export function triggerName(market: MarketStore, r: TriggerShape): string {
  const i = market.instrument(r.instrument);
  const op = r.op === 'atOrAbove' ? '≥' : r.op === 'atOrBelow' ? '≤' : name(r.op);
  const level = i === undefined ? r.level.toString() : showPrice(r.level, i.tick);
  const does = r.positionSide === undefined ? '' : ` to ${legText(r.side, r.positionSide)}`;
  return `${i?.symbol ?? String(r.instrument)} ${name(r.side)}${does}, ${name(r.source)} ${op} ${level}`;
}

/**
 * What a trigger is in two to four letters: a reduce-only one is its
 * position's TP or SL (one that closes a leg always is); one that may open
 * a position, a STP or a TP.
 */
export function triggerShort(r: TriggerShape): string {
  if (typeof r.side !== 'string' || typeof r.op !== 'string') return 'TRIGGER';
  if (r.op !== triggerOp('stop', r.side)) return 'TP';
  return protects(r) ? 'SL' : 'STP';
}

/** Whether a trigger only closes: reduce only, or on a leg its side closes. */
export const protects = (r: TriggerShape): boolean =>
  r.positionSide === undefined ? r.reduceOnly : closesLeg(r.side, r.positionSide);

/** The open triggers that protect a position of `lots` (signed) on `i`: the take profits first. */
export function protecting<T extends TriggerShape>(
  i: Instrument,
  lots: bigint,
  triggers: readonly T[],
): T[] {
  if (lots === 0n) return [];
  const closing = lots > 0n ? 'sell' : 'buy';
  // On a hedged account the position is a leg: only what names it.
  const leg = lots > 0n ? 'long' : 'short';
  const own = triggers.filter(
    (t) =>
      t.instrument === i.id &&
      protects(t) &&
      t.side === closing &&
      (t.positionSide === undefined || t.positionSide === leg),
  );
  return ['TP', 'SL'].flatMap((k) => own.filter((t) => triggerShort(t) === k));
}

/** Those in words, "TP 1,010.00 · SL 990.00", or `null` with none. */
export function protectionText(
  i: Instrument,
  lots: bigint,
  triggers: readonly TriggerShape[],
): string | null {
  const own = protecting(i, lots, triggers);
  if (own.length === 0) return null;
  return own.map((t) => `${triggerShort(t)} ${showPrice(t.level, i.tick)}`).join(' · ');
}

/** Those as the TP / SL column shows them, "1,010.00 / 990.00", or `null` with none. */
export function protectionLevels(i: Instrument, own: readonly TriggerShape[]): string | null {
  if (own.length === 0) return null;
  // Of several, the one the price meets first.
  const first = (kind: string) => {
    const t = own
      .filter((x) => triggerShort(x) === kind)
      .reduce<TriggerShape | undefined>(
        (a, x) =>
          a === undefined || (x.op === 'atOrAbove' ? x.level < a.level : x.level > a.level) ? x : a,
        undefined,
      );
    return t === undefined ? null : showPrice(t.level, i.tick);
  };
  const [tp, sl] = [first('TP'), first('SL')];
  const more = own.length - (tp === null ? 0 : 1) - (sl === null ? 0 : 1);
  return `${tp ?? '—'} / ${sl ?? '—'}${more > 0 ? ` +${String(more)}` : ''}`;
}

/** A trigger's Cancel name: "Cancel sell stop XYZ-PERP at 1,030.00". */
export function cancelName(market: MarketStore, r: TriggerShape): string {
  const i = market.instrument(r.instrument);
  const side = name(r.side);
  const kind =
    typeof r.side === 'string' && typeof r.op === 'string'
      ? r.op === triggerOp('stop', r.side)
        ? 'stop'
        : 'take profit'
      : 'trigger';
  const level = i === undefined ? r.level.toString() : showPrice(r.level, i.tick);
  return `Cancel ${side} ${kind} ${rowName(i?.symbol ?? String(r.instrument), r.positionSide)} at ${level}`;
}
