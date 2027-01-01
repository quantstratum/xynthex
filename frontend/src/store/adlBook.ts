// The ADL closes of an account its owner has not dismissed, kept in
// `localStorage` under one key per account. An ADL close is not the owner's
// doing and can leave a hedge with one side only, so its notice stays until
// it is dismissed: after a reload, with no order session to replay the
// reports (the account view's snapshot does not carry them), and in the next
// run, whose reports start again. Each close is kept with what its words
// need, since the next run numbers the instruments again.
//
// A logout removes what was not dismissed (`forgetAdl`): what an account
// held does not stay in a browser it left.

import {
  lotsFromWire,
  positionFromWire,
  publishedFromWire,
  quantaFromWire,
  u64FromWire,
  type Lots,
  type PositionLots,
  type PublishedDecimal,
  type Quanta,
} from '../units';
import type { AdlView } from './account';
import type { Instrument } from './market';

/** One close as kept: the run's report, and its instrument's units. */
export interface KeptClose {
  readonly run: string;
  readonly acctSeq: bigint;
  readonly symbol: string;
  readonly tick: PublishedDecimal;
  readonly lot: PublishedDecimal;
  readonly contractSize: PublishedDecimal;
  /** The position before the close: `null` for a side this build does not know. */
  readonly held: 'long' | 'short' | null;
  /** The account was hedged: `position` is the net, not what the leg has left. */
  readonly leg: boolean;
  readonly lots: Lots;
  readonly position: PositionLots;
  readonly cash: Quanta;
  readonly decimals: number;
  readonly atMark: boolean;
}

/** Closes of one position (a symbol and its side), added up. */
export interface AdlGroup {
  readonly key: string;
  readonly symbol: string;
  readonly held: KeptClose['held'];
  /** The units, and what is left, of the newest close. */
  readonly last: KeptClose;
  readonly count: number;
  readonly lots: bigint;
  /** Gross cash, absolute: what was paid or received for the lots. */
  readonly cash: bigint;
  /** How many of them closed at the mark. */
  readonly atMark: number;
}

const PREFIX = 'xynthex.adl.';
/** The closes kept, and the dismissed ones remembered: the newest. */
const OPEN_MAX = 500;
const DONE_MAX = 2_000;

interface Stored {
  readonly open: readonly string[];
  /** `<run>:<acctSeq>` of each close dismissed: a replay does not bring it back. */
  readonly done: readonly string[];
}

const EMPTY: Stored = { open: [], done: [] };

/** Used where storage is refused: the notice then lasts as long as the page. */
const memory = new Map<string, string>();
const listeners = new Set<() => void>();

const idOf = (c: Pick<KeptClose, 'run' | 'acctSeq'>): string => `${c.run}:${c.acctSeq.toString()}`;

/** The account's book as text: the same text while nothing changed. */
export function readAdlText(account: number): string {
  const key = PREFIX + String(account);
  try {
    return window.localStorage.getItem(key) ?? memory.get(key) ?? '';
  } catch {
    return memory.get(key) ?? '';
  }
}

function writeText(account: number, text: string | null): void {
  const key = PREFIX + String(account);
  memory.delete(key);
  try {
    if (text === null) window.localStorage.removeItem(key);
    else window.localStorage.setItem(key, text);
  } catch {
    if (text !== null) memory.set(key, text);
  }
  for (const l of listeners) l();
}

/** Hear of a change made by this page, or by another tab of the account. */
export function onAdlChange(listener: () => void): () => void {
  listeners.add(listener);
  window.addEventListener('storage', listener);
  return () => {
    listeners.delete(listener);
    window.removeEventListener('storage', listener);
  };
}

const isTexts = (v: unknown): v is string[] =>
  Array.isArray(v) && v.every((x) => typeof x === 'string');

function parseStored(text: string): Stored {
  if (text === '') return EMPTY;
  try {
    const v = JSON.parse(text) as { open?: unknown; done?: unknown } | null;
    return isTexts(v?.open) && isTexts(v.done) ? { open: v.open, done: v.done } : EMPTY;
  } catch {
    return EMPTY;
  }
}

function packed(c: KeptClose): string {
  return JSON.stringify([
    c.run,
    c.acctSeq.toString(),
    c.symbol,
    c.tick,
    c.lot,
    c.contractSize,
    c.held,
    c.leg,
    c.lots.toString(),
    c.position.toString(),
    c.cash.toString(),
    c.decimals,
    c.atMark,
  ]);
}

/** A kept close, or `null` for one that is not ours (another build's, or edited). */
function unpacked(text: string): KeptClose | null {
  try {
    const v = JSON.parse(text) as unknown[];
    const [run, acctSeq, symbol, tick, lot, size, held, leg, lots, position, cash, decimals, mark] =
      v;
    if (typeof run !== 'string' || typeof symbol !== 'string' || typeof decimals !== 'number') {
      return null;
    }
    return {
      run,
      acctSeq: u64FromWire(String(acctSeq)),
      symbol,
      tick: publishedFromWire(String(tick)),
      lot: publishedFromWire(String(lot)),
      contractSize: publishedFromWire(String(size)),
      held: held === 'long' || held === 'short' ? held : null,
      leg: leg === true,
      lots: lotsFromWire(String(lots)),
      position: positionFromWire(String(position)),
      cash: quantaFromWire(String(cash)),
      decimals,
      atMark: mark === true,
    };
  } catch {
    return null;
  }
}

const closesOf = (s: Stored): KeptClose[] =>
  s.open.map(unpacked).filter((c): c is KeptClose => c !== null);

/** The closes not dismissed, oldest first. */
export const openCloses = (text: string): readonly KeptClose[] => closesOf(parseStored(text));

/** In the order they happened: run by run as they came, each by `acctSeq`. */
function ordered(closes: readonly KeptClose[]): KeptClose[] {
  const runs = [...new Set(closes.map((c) => c.run))];
  return runs.flatMap((run) =>
    closes
      .filter((c) => c.run === run)
      .sort((a, b) => (a.acctSeq < b.acctSeq ? -1 : a.acctSeq > b.acctSeq ? 1 : 0)),
  );
}

/**
 * Keep the run's closes that are neither kept nor dismissed. One whose
 * instrument is not defined yet waits for the definition: the caller asks
 * again when the instruments change.
 */
export function recordAdl(
  account: number,
  run: string,
  decimals: number,
  closes: readonly AdlView[],
  instrument: (id: number) => Instrument | undefined,
): void {
  if (closes.length === 0) return;
  const stored = parseStored(readAdlText(account));
  const open = closesOf(stored);
  const known = new Set([...stored.done, ...open.map(idOf)]);
  const fresh = closes.flatMap((x): KeptClose[] => {
    const i = instrument(x.instrument);
    if (i === undefined || known.has(idOf({ run, acctSeq: x.acctSeq }))) return [];
    return [
      {
        run,
        acctSeq: x.acctSeq,
        symbol: i.symbol,
        tick: i.tick,
        lot: i.lot,
        contractSize: i.contractSize,
        held: x.side === 'buy' ? 'long' : x.side === 'sell' ? 'short' : null,
        leg: x.positionSide !== undefined,
        lots: x.lots,
        position: x.position as PositionLots,
        cash: x.cash,
        decimals,
        atMark: x.atMark,
      },
    ];
  });
  if (fresh.length === 0) return;
  const all = ordered([...open, ...fresh]).slice(-OPEN_MAX);
  writeText(account, JSON.stringify({ open: all.map(packed), done: stored.done }));
}

/** Dismiss the closes shown; one that came meanwhile stays. */
export function dismissAdl(account: number, shown: readonly KeptClose[]): void {
  const stored = parseStored(readAdlText(account));
  const gone = new Set(shown.map(idOf));
  const open = closesOf(stored).filter((c) => !gone.has(idOf(c)));
  const done = [...new Set([...stored.done, ...gone])].slice(-DONE_MAX);
  writeText(account, JSON.stringify({ open: open.map(packed), done }));
}

/** At a logout: drop the closes not dismissed, keep which ones were (no amounts). */
export function forgetAdl(account: number): void {
  const { open, done } = parseStored(readAdlText(account));
  if (open.length === 0) return;
  writeText(account, done.length === 0 ? null : JSON.stringify({ open: [], done }));
}

const abs = (v: bigint): bigint => (v < 0n ? -v : v);

/** One group per position, the one closed last first. */
export function adlGroups(closes: readonly KeptClose[]): readonly AdlGroup[] {
  const groups = new Map<string, AdlGroup>();
  for (const c of closes) {
    const key = `${c.symbol}:${c.held ?? ''}`;
    const g = groups.get(key);
    groups.delete(key);
    groups.set(key, {
      key,
      symbol: c.symbol,
      held: c.held,
      last: c,
      count: (g?.count ?? 0) + 1,
      lots: (g?.lots ?? 0n) + c.lots,
      cash: (g?.cash ?? 0n) + abs(c.cash),
      atMark: (g?.atMark ?? 0) + (c.atMark ? 1 : 0),
    });
  }
  return [...groups.values()].reverse();
}
