// Position averages and PnL derived in the client from this run's fills
// and the mark (XM8-02): the wire carries the position in lots only
// (gateway.md 13.8.4). Average cost: a fill that adds to a position adds
// its cost; one that reduces it realises the difference against the
// average; one that crosses zero opens the rest at its price.
//
// Everything stays in ticks and lots (`bigint`); `units.ts` turns the
// result into quote values. The only rounding is the cost removed by a
// partial close (`cost * closed / |position|`, toward zero), below one
// tick times one lot.

import {
  exact,
  exactDiv,
  exactInt,
  exactMul,
  exactSub,
  type Exact,
  type PublishedDecimal,
  exactAdd,
} from '../units';
import type { FillEvent } from './account';
import type { PositionSide } from '../wire/orders';

export interface FillStats {
  /** Signed lots: positive long. */
  readonly lots: bigint;
  /** Signed cost of the open position, ticks times lots (sign of `lots`). */
  readonly cost: bigint;
  /** Realised PnL, ticks times lots. */
  readonly realized: bigint;
  /** Fills whose side the client does not know were skipped. */
  readonly skipped: number;
}

const abs = (v: bigint): bigint => (v < 0n ? -v : v);
const sign = (v: bigint): bigint => (v < 0n ? -1n : v > 0n ? 1n : 0n);

/** Fold fills (oldest first) into a position with average cost. */
export function fillStats(fills: readonly FillEvent[]): FillStats {
  return foldFills(fills, null);
}

/**
 * Each fill's realised PnL (ticks times lots) by `acctSeq`, from fills of
 * one instrument, oldest first: 0 for a fill that only opens or adds.
 */
export function realizedByFill(fills: readonly FillEvent[]): ReadonlyMap<bigint, bigint> {
  // Memoised on the ledger and its length, as `ledgerStats`: an account
  // event that adds no fill here does not fold the ledger again.
  const hit = byFill.get(fills);
  if (hit !== undefined && hit.n === fills.length) return hit.out;
  const out = new Map<bigint, bigint>();
  for (const own of fillsByLeg(fills).values()) foldFills(own, out);
  byFill.set(fills, { n: fills.length, out });
  return out;
}

const legs = new WeakMap<
  readonly FillEvent[],
  { readonly n: number; readonly out: ReadonlyMap<PositionSide | null, readonly FillEvent[]> }
>();

/**
 * One instrument's fills (oldest first) by the leg they moved, on a hedged
 * account (ADR 0028); under `null` those of the net position, which are all
 * of them on a one way account. A liquidation's fill names no leg: it
 * closes the one its side closes.
 */
export function fillsByLeg(
  fills: readonly FillEvent[],
): ReadonlyMap<PositionSide | null, readonly FillEvent[]> {
  const hit = legs.get(fills);
  if (hit?.n === fills.length) return hit.out;
  const out = new Map<PositionSide | null, readonly FillEvent[]>();
  if (fills.every((f) => f.positionSide === undefined)) {
    out.set(null, fills);
  } else {
    const held = { long: 0n, short: 0n };
    const groups = { long: [] as FillEvent[], short: [] as FillEvent[], net: [] as FillEvent[] };
    for (const f of fills) {
      const closes = f.side === 'sell' ? 'long' : 'short';
      const leg = f.positionSide ?? (held[closes] > 0n ? closes : null);
      groups[leg ?? 'net'].push(f);
      const qty: bigint = f.qty;
      if (leg !== null) held[leg] += leg === closes ? -qty : qty;
    }
    if (groups.net.length > 0) out.set(null, groups.net);
    out.set('long', groups.long);
    out.set('short', groups.short);
  }
  legs.set(fills, { n: fills.length, out });
  return out;
}

const byFill = new WeakMap<
  readonly FillEvent[],
  { readonly n: number; readonly out: ReadonlyMap<bigint, bigint> }
>();

function foldFills(fills: readonly FillEvent[], each: Map<bigint, bigint> | null): FillStats {
  let lots = 0n;
  let cost = 0n;
  let realized = 0n;
  let skipped = 0;
  for (const f of fills) {
    if (f.side !== 'buy' && f.side !== 'sell') {
      skipped += 1;
      continue;
    }
    const q: bigint = f.side === 'buy' ? f.qty : -(f.qty as bigint);
    const p = f.price;
    if (lots === 0n || sign(lots) === sign(q)) {
      lots += q;
      cost += p * q;
      each?.set(f.acctSeq, 0n);
      continue;
    }
    const closed = abs(q) < abs(lots) ? abs(q) : abs(lots);
    const removed = (cost * closed) / abs(lots);
    const gain = sign(lots) * p * closed - removed;
    each?.set(f.acctSeq, gain);
    realized += gain;
    cost -= removed;
    lots -= sign(lots) * closed;
    const rest = abs(q) - closed;
    if (lots === 0n) cost = 0n;
    if (rest > 0n) {
      lots = sign(q) * rest;
      cost = p * lots;
    }
  }
  return { lots, cost, realized, skipped };
}

export interface Instrumented {
  readonly tick: PublishedDecimal;
  readonly lot: PublishedDecimal;
  readonly contractSize: PublishedDecimal;
}

/** Ticks times lots as a quote amount: `v * tick * lot * contractSize`. */
export function quoteOf(v: bigint, i: Instrumented): Exact {
  return exactMul(
    exactMul(exactMul(exactInt(v), exact(i.tick)), exact(i.lot)),
    exact(i.contractSize),
  );
}

/** The average entry price (quote per unit), to two more decimals than the tick. */
export function averagePrice(s: FillStats, i: Instrumented, scale: number): Exact | null {
  if (s.lots === 0n) return null;
  return exactDiv(exactMul(exactInt(s.cost), exact(i.tick)), exactInt(s.lots), scale);
}

/** Unrealised PnL at the mark: `(mark * lots * lot - cost * tick * lot) * contractSize`. */
export function unrealized(s: FillStats, mark: PublishedDecimal, i: Instrumented): Exact {
  const atMark = exactMul(
    exactMul(exactMul(exact(mark), exactInt(s.lots)), exact(i.lot)),
    exact(i.contractSize),
  );
  return exactSub(atMark, quoteOf(s.cost, i));
}

/** Notional of a quantity at a price: `ticks * tick * lots * lot * contractSize`. */
export function notional(ticks: bigint, lots: bigint, i: Instrumented): Exact {
  return quoteOf(ticks * lots, i);
}

const folded = new WeakMap<
  readonly FillEvent[],
  { readonly n: number; readonly stats: FillStats }
>();

/**
 * `fillStats` of a ledger, memoised on the ledger and its length (the
 * account store appends to it in place; a reset makes a new one): a mark
 * tick does not fold the fills again.
 */
export function ledgerStats(fills: readonly FillEvent[]): FillStats {
  const hit = folded.get(fills);
  if (hit?.n === fills.length) return hit.stats;
  const stats = fillStats(fills);
  folded.set(fills, { n: fills.length, stats });
  return stats;
}

/** What the fill-derived figures of a position need from the account store. */
export interface FillSource {
  runFills(instrument: number): readonly FillEvent[];
  positionLots(instrument: number): bigint;
  legLots(instrument: number, leg: PositionSide): bigint;
  ledgerFull(): boolean;
  replayGap(): bigint | null;
  isReplaying(): boolean;
}

export interface PositionStats {
  readonly stats: FillStats;
  /**
   * The fills the client holds add up to the account view's position:
   * no fill of unknown side, no ledger overflow, no replay gap, recovery
   * done, and the same lots. Otherwise part of the history is missing and
   * the average and PnL are not shown.
   */
  readonly complete: boolean;
}

/** The position's fill-derived stats and whether they can be trusted (one rule for the table and the chart). */
export function positionStats(
  account: FillSource,
  instrument: number,
  viewLots: bigint,
  /** Those of one leg, on a hedged account. */
  fills: readonly FillEvent[] = account.runFills(instrument),
): PositionStats {
  const stats = ledgerStats(fills);
  const complete =
    stats.lots === viewLots &&
    stats.skipped === 0 &&
    !account.ledgerFull() &&
    account.replayGap() === null &&
    !account.isReplaying();
  return { stats, complete };
}

/** What a group of `fillsByLeg` holds in the view: its leg, or what is on no leg. */
export function groupLots(
  account: FillSource,
  instrument: number,
  leg: PositionSide | null,
): bigint {
  if (leg !== null) return account.legLots(instrument, leg);
  const legs = account.legLots(instrument, 'long') + account.legLots(instrument, 'short');
  return account.positionLots(instrument) - legs;
}

/**
 * Whether the run's fills explain the whole position in `instrument`, each
 * leg on its own: a carried pair and a carried flat have the same net.
 */
export function historyComplete(account: FillSource, instrument: number): boolean {
  return [...fillsByLeg(account.runFills(instrument))].every(
    ([leg, fills]) =>
      positionStats(account, instrument, groupLots(account, instrument, leg), fills).complete,
  );
}

/** A market order walked through the live book: the cash of what the levels hold, and how much they hold. */
export interface BookWalk {
  /** The notional (or an option's premium) of the lots the levels fill, in the quote. */
  readonly cash: Exact;
  /** The lots the levels fill: `wanted` when the book is deep enough. */
  readonly filled: bigint;
  /** The sum of each level's price times what it fills, in ticks times lots. */
  readonly ticks: bigint;
  /** The lots asked for. */
  readonly wanted: bigint;
}

/**
 * A market order's quantity walked through the live levels of one side
 * (asks for a buy, bids for a sell), best first: the notional (an option's
 * premium) of what they fill and how much that is; `null` when the book is
 * missing or that side holds nothing.
 */
export function walkBook(
  levels: readonly { readonly price: bigint; readonly qty: bigint }[] | undefined,
  lots: bigint,
  i: Instrumented,
): BookWalk | null {
  if (levels === undefined || lots <= 0n) return null;
  let left = lots;
  let cash = exactInt(0n);
  let ticks = 0n;
  for (const l of levels) {
    if (left === 0n) break;
    const take = l.qty < left ? l.qty : left;
    cash = exactAdd(cash, notional(l.price, take, i));
    ticks += l.price * take;
    left -= take;
  }
  return left === lots ? null : { cash, filled: lots - left, wanted: lots, ticks };
}

/**
 * The walk's average price as a whole tick, rounded against the order (up
 * for a buy, down for a sell): the price a market order's fee and margin
 * estimates use, as a limit order's use its limit. At most one tick worse
 * than the exact average.
 */
export function walkPrice(walk: Pick<BookWalk, 'ticks' | 'filled'>, buy: boolean): bigint {
  const q = walk.ticks / walk.filled;
  return buy && q * walk.filled !== walk.ticks ? q + 1n : q;
}

/** The lots the levels of one side hold in all (0 with no book). */
export function bookDepth(levels: readonly { readonly qty: bigint }[] | undefined): bigint {
  return levels === undefined ? 0n : levels.reduce((a, l) => a + l.qty, 0n);
}
