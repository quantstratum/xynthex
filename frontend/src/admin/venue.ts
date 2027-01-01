// What the panel knows of the venue (crates/xynthex-auth/src/admin_venue.rs):
// the run, the actors, the books and the accounts, read every two seconds.
import { useCallback, useEffect, useState } from 'react';
import {
  exact,
  exactAdd,
  exactInt,
  exactSign,
  exactSub,
  groupThousands,
  publishedFromWire,
  ratioOf,
  showExact,
  showMoneyExact,
  showSigned,
  showSignedMoney,
  u64FromWire,
  wallCountdown,
  type Exact,
} from '../units';
import { outcomeText } from '../ui/liquidation';
import type { Outcome } from '../wire/orders';
import { call, grouped, messageOf, sentence, utc } from './api';

export type Family = 'marketMaker' | 'arbitrageur' | 'retail' | 'taker';
export type BookKind = 'spot' | 'perpetual' | 'future' | 'option';
export type AccountState = 'healthy' | 'reduceOnly' | 'default';

export interface Param {
  readonly name: string;
  readonly value: string;
  readonly unit: string;
}

export interface Actor {
  readonly id: number;
  readonly name: string;
  readonly family: Family;
  readonly kind: string;
  readonly book: string;
  readonly params: readonly Param[];
  /** Its entry in the roster; none for one that every run has. */
  readonly entry?: string;
}

export interface Books {
  readonly kind: BookKind;
  readonly instruments: number;
  readonly openOrders: string;
  readonly orders: string;
  readonly trades: string;
  readonly volume: string;
  readonly openInterest: string | null;
}

export interface Liquidated {
  readonly count: number;
  /** When the last one began, UNIX seconds. */
  readonly at: number;
  /** How it ended; `null` while the venue works on it. */
  readonly outcome: Outcome | null;
}

export interface Account {
  readonly id: number;
  readonly cash: string;
  readonly base: string;
  readonly equity: string;
  /** The equity since the run opened, without deposits. */
  readonly change: string;
  /** `change` without the price of the XYZ held when the run opened. */
  readonly trading: string;
  readonly state: AccountState;
  readonly openOrders: string;
  readonly orders: string;
  readonly rejected: string;
  readonly volume: string;
  /** Its liquidations in the run; `null` without one. */
  readonly liquidated: Liquidated | null;
  readonly sessions: number;
  /** In hedge mode each leg of a derivative is a position of its own. */
  readonly hedge: boolean;
  readonly positions: number;
  /** The net delta of its positions, XYZ: an option counts by its delta. */
  readonly net: string;
  /** Those it sent in the run; `null` for one that is of no market maker
      that hedges. An exchange of an older release says nothing. */
  readonly hedges?: string | null;
  /** The times it moved an order of its own. This and the three after it are
      of the run, and an exchange of an older release says none. */
  readonly requotes?: string;
  readonly trades?: string;
  /** While it quotes and has not traded: its quote nearest to the best one,
      each in basis points from the middle price. */
  readonly quote?: { readonly symbol: string; readonly own: string; readonly best: string };
  /** While it looks for packages and has not traded: USDC the best one left
      after fees, `null` when none had a price, and what one has to pass. */
  readonly edge?: { readonly best: string | null; readonly above: string };
}

/** An open position, or one leg of it for an account in hedge mode. */
export interface Position {
  readonly symbol: string;
  /** Of a leg; `null` for a net position. */
  readonly side: 'long' | 'short' | null;
  readonly quantity: string;
  readonly entryPrice: string | null;
  /** `null` while the instrument has no mark. */
  readonly upnl: string | null;
}

/** The writer of the history, since the run opened (crates/xynthex-history). */
export interface History {
  /** `warning`: too many runs in a row began before the history's end. */
  readonly state: 'ok' | 'warning' | 'failed';
  /** Releases of the market's feed recorded, and lost while the writer was behind. */
  readonly written: string;
  readonly dropped: string;
  /** Batches of the accounts' fills and cash lost the same way. */
  readonly accountDropped: string;
  /** Runs in a row that began before the history's end. */
  readonly restartStreak: string;
  /** Why it stopped, or did not open. */
  readonly failed: string | null;
}

export interface Run {
  readonly runId: string;
  readonly phase: string;
  readonly k?: string;
  readonly startWall?: string;
  readonly endWall?: string;
  readonly previous?: {
    readonly runId: string;
    readonly verification: string;
    readonly reason?: string;
  };
  readonly verifyMismatch?: number;
  /** What it waits for before it starts, `verification`, and of which run. */
  readonly waitingFor?: string;
  readonly waitingOn?: string;
  readonly arbitrage?: { readonly started: string; readonly executed: string };
  /** Missing where the deployment keeps none. */
  readonly history?: History;
}

/** What follows `actors` is missing before the first second of a run. */
/** Why no run uses the saved actors. */
export interface RosterProblem {
  readonly reason: string;
  /** Their file did not read. */
  readonly file?: boolean;
  /** The one at fault, when it is one; `running` is its name in this run, if it is in it. */
  readonly actor?: { readonly id: string; readonly name: string; readonly running: string | null };
}

/** The name the one at fault has in this run, when it is another. */
export const alsoNamed = (of: { readonly name: string; readonly running: string | null }) =>
  of.running === null || of.running === of.name ? '' : `, ${of.running} in this run`;

export interface Venue {
  readonly runId: string;
  readonly actors: readonly Actor[];
  /** Those of `actors` that were stopped in this run and have nothing left. */
  readonly off?: readonly number[];
  /** While no run uses the saved actors. */
  readonly rosterProblem?: RosterProblem;
  readonly t?: string;
  readonly index?: string;
  readonly liquidations?: string;
  readonly books?: readonly Books[];
  readonly accounts?: readonly Account[];
}

export interface User {
  readonly account: number;
  readonly kind: 'google' | 'temporary';
  /** With its first letter only. */
  readonly email: string | null;
  /** UNIX seconds. */
  readonly createdAt: number;
  readonly lastSeenAt: number;
}

export interface VenueState {
  /** `null` between two runs, while the exchange does not answer. */
  readonly run: Run | null;
  readonly venue: Venue | null;
  readonly users: readonly User[];
}

export interface AccountDetail {
  readonly account: Account;
  readonly positions: readonly Position[];
}

export const readVenue = () => call<VenueState>('GET', '/state');
export const readAccount = (id: number) => call<AccountDetail>('GET', `/accounts/${String(id)}`);
export const setSpeed = (speed: string) => call<unknown>('POST', '/run/speed', { speed });
export const stopRun = (runId: string) => call<unknown>('POST', '/run/stop', { runId });

/** What a link of the panel is about: "1001" of "#actors/1001". */
export const targetOf = (hash: string): string | null => hash.split('/')[1] ?? null;

/** How often the panel reads the venue. */
export const EVERY_MS = 2_000;

/** A reading, with the one before it in the same run for the rates. */
export interface Reading {
  readonly now: VenueState;
  readonly before: Venue | null;
  /** The browser's clock, ms. */
  readonly at: number;
  /** The last reading the exchange answered; none since the page opened. */
  readonly answered?: number;
}

export interface Live {
  readonly reading: Reading | null;
  /** Why the last request failed; the reading shown is then an older one. */
  readonly failed: string | null;
  readonly retry: () => void;
}

/** Reads the venue every {@link EVERY_MS} while the page is on screen. */
export function useVenue(onError: (e: unknown) => boolean): Live {
  const [reading, setReading] = useState<Reading | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  const read = useCallback(
    () =>
      readVenue().then(
        (now) => {
          const at = Date.now();
          setReading((was) => {
            const answered = now.run === null ? was?.answered : at;
            return {
              now,
              at,
              before: was?.now.venue?.runId === now.venue?.runId ? (was?.now.venue ?? null) : null,
              ...(answered === undefined ? {} : { answered }),
            };
          });
          setFailed(null);
        },
        (e: unknown) => {
          if (!onError(e)) setFailed(messageOf(e));
        },
      ),
    [onError],
  );
  useEffect(() => {
    let timer: ReturnType<typeof setTimeout> | undefined;
    let open = true;
    // The next request waits for the answer: a slow service gets no queue.
    const loop = async () => {
      if (!document.hidden) await read();
      if (open) timer = setTimeout(() => void loop(), EVERY_MS);
    };
    void loop();
    return () => {
      open = false;
      clearTimeout(timer);
    };
  }, [read]);
  return { reading, failed, retry: () => void read() };
}

// ----- text -----

const value = (text: string): Exact => exact(publishedFromWire(text));
export const count = (digits: string) => groupThousands(digits);
export const money = (text: string) => showMoneyExact(value(text));
export const signedMoney = (text: string) => showSignedMoney(value(text));
export const xyz = (text: string) => showExact(value(text), 2);
export const signedXyz = (text: string) => showSigned(value(text), 2);
export const signOf = (text: string) => exactSign(value(text));

const ZERO: Exact = exactInt(0n);
/** The sum of published values, to show with `showExact`. */
export const sum = (texts: readonly string[]): Exact =>
  texts.reduce((a, t) => exactAdd(a, value(t)), ZERO);

/** Largest first. */
export const byValue = (a: string, b: string) => exactSign(exactSub(value(b), value(a)));

export const total = (digits: readonly string[]): bigint =>
  digits.reduce((n, d) => n + u64FromWire(d), 0n);

/** Orders a second of simulated time since the last reading; `—` without one. */
export function perSecond(
  now: Venue,
  before: Venue | null,
  orders: (v: Venue) => readonly string[],
): string {
  if (now.t === undefined || before?.t === undefined) return '—';
  const span = u64FromWire(now.t) - u64FromWire(before.t);
  const more = total(orders(now)) - total(orders(before));
  const rate = span > 0n && more >= 0n ? ratioOf(more, span, 1_000_000_000n, 0) : null;
  return rate === null ? '—' : showExact(rate, 0);
}

/** The wall time left of a live run, `mm:ss`. */
export function timeLeft(run: Run, at: number): string | null {
  if (run.phase !== 'live' || run.endWall === undefined) return null;
  const left = wallCountdown(u64FromWire(run.endWall), at);
  return left.ahead ? left.text : '00:00';
}

export const shortId = (id: string) => id.slice(0, 8);

const PHASES: Readonly<Record<string, string>> = {
  starting: 'Starting',
  live: 'Live',
  sealing: 'Sealing',
  ended: 'Ended',
};
const waits = (run: Run) => run.waitingFor === 'verification';
export const phaseText = (run: Run) =>
  waits(run) ? 'Waiting for verification' : (PHASES[run.phase] ?? run.phase);

/** Why the run has not started, as the exchange says it; `null` when it does not wait. */
export function waitingText(run: Run): string | null {
  if (!waits(run)) return null;
  const which = run.waitingOn === undefined ? 'a past run' : `run ${shortId(run.waitingOn)}`;
  return `The next run starts once ${which} is verified. Until then there is no run to change or stop.`;
}

/** With no answer for this long it is no change of run. */
const SILENT_MS = 30_000;

/** Why there is no live run to show, in every section. */
export function noRunText({ now, at, answered }: Reading): string {
  if (now.run !== null) return waitingText(now.run) ?? 'The exchange is between two runs.';
  return answered !== undefined && at - answered >= SILENT_MS
    ? `The exchange has not answered since ${timeOf(answered / 1000)}.`
    : 'The exchange is between two runs, or it does not answer.';
}

/** The time of day of UNIX seconds: `19:08:22 UTC`. */
export const timeOf = (secs: number) => utc(secs, 'second').slice(11);

/** What happened to `name`, and how it ended. */
export function liquidationOf(name: string, { at, outcome }: Liquidated) {
  return outcome === null
    ? {
        title: `${name} has been in liquidation since ${timeOf(at)}`,
        why: 'The venue is still closing what it holds.',
      }
    : {
        title: `${name} was liquidated at ${timeOf(at)}${outcome === 'recovered' ? ' and recovered' : ''}`,
        why: sentence(outcomeText(outcome)),
      };
}

/** The same in the detail of an account or an actor. */
export function liquidationFacts(of: Liquidated | null): readonly (readonly [string, string])[] {
  if (of === null) return [['Liquidations, run', '0']];
  const how = of.outcome === null ? 'under way' : outcomeText(of.outcome);
  return [
    ['Liquidations, run', grouped(of.count)],
    ['Last liquidation', `${timeOf(of.at)}: ${how}`],
  ];
}

/** `Long` or `Short`: the leg, or the sign of a net position. */
export const sideText = (p: Position) =>
  (p.side ?? (signOf(p.quantity) < 0 ? 'short' : 'long')) === 'long' ? 'Long' : 'Short';

const VERIFICATIONS: Readonly<Record<string, string>> = {
  verified: 'Verified',
  verifying: 'Verifying',
  mismatch: 'Mismatch',
  unverifiable: 'Cannot be verified',
};
export const verificationText = (v: string) => VERIFICATIONS[v] ?? v;

/** Why the history stopped, without the name each of its errors begins with. */
export const historyError = ({ failed }: History) =>
  (failed ?? 'no reason given').replace(/^history store: /, '');

/** What the run's facts say of the history. */
export function historyFacts(run: Run): readonly (readonly [string, string])[] {
  const h = run.history;
  if (h === undefined) return [['History', run.phase === 'live' ? 'Off' : '—']];
  const state = {
    ok: 'Recording',
    warning: 'Recording, but the runs do not follow one another',
    failed: `Not recording: ${historyError(h)}`,
  };
  return [
    ['History', state[h.state]],
    ['Market releases recorded', count(h.written)],
    ['Market releases lost', count(h.dropped)],
    ['Account batches lost', count(h.accountDropped)],
  ];
}

/** A parameter as shown: thousands apart, and no plural for one. */
export function paramText({ value: v, unit }: Param): string {
  const text = /^\d+$/.test(v) ? groupThousands(v) : v;
  if (unit === '') return text;
  return `${text} ${v === '1' ? unit.replace(/^(tick|lot|sample)s\b/, '$1') : unit}`;
}

export const STATES: Readonly<Record<AccountState, string>> = {
  healthy: 'Healthy',
  reduceOnly: 'Reduce only',
  default: 'Default',
};

export const FAMILIES: readonly { readonly id: Family; readonly label: string }[] = [
  { id: 'marketMaker', label: 'Market makers' },
  { id: 'arbitrageur', label: 'Arbitrageurs' },
  { id: 'retail', label: 'Retail' },
  { id: 'taker', label: 'Other takers' },
];

const paramOf = (actor: Actor, name: string) => actor.params.find((p) => p.name === name);
/** Where a market maker hedges, as the exchange says it, in a sentence. */
const HEDGES_IN: Readonly<Record<string, string>> = {
  'XYZ spot': 'hedges in spot',
  'XYZ-PERP': 'hedges in the perpetual',
  'Nearest future': 'hedges in the nearest future',
  None: 'does not hedge',
};
export const hedgesIn = (actor: Actor | null): string | null =>
  HEDGES_IN[(actor === null ? undefined : paramOf(actor, 'Hedges in')?.value) ?? ''] ?? null;

/** The most net delta a market maker of this run may have, what it hedges
    past, and the hedges it sent; nothing for an actor without a limit. */
export function hedgeFacts(
  actor: Actor | undefined,
  { hedges }: Account,
): readonly (readonly [string, string])[] {
  if (actor === undefined || hedges === undefined || hedges === null) return [];
  const row = (label: string, name: string) => {
    const p = paramOf(actor, name);
    return p === undefined ? [] : [[label, paramText(p)] as const];
  };
  return [
    ...row('Delta limit', 'Delta limit'),
    ...row('Hedges past a delta of', 'Hedges past'),
    ['Hedges, run', count(hedges)],
  ];
}

/** Whether orders of `actor` rest in the books: the others send market
    orders, or orders that end at once, and never have one there. Those of an
    account of nobody's list may. */
export const rests = (actor: Actor | undefined) =>
  actor === undefined || actor.family === 'marketMaker' || actor.kind === 'Limit orders';

/** What an account did in the run. */
export const activityFacts = (
  actor: Actor | undefined,
  a: Account,
): readonly (readonly [string, string])[] => [
  ...(rests(actor) ? [['Live orders', count(a.openOrders)] as const] : []),
  ['Orders, run', count(a.orders)],
  ...(rests(actor) && a.requotes !== undefined
    ? [['Requotes, run', count(a.requotes)] as const]
    : []),
  ...(a.trades === undefined ? [] : [['Trades, run', count(a.trades)] as const]),
  ['Rejected, run', count(a.rejected)],
];

/** Why an actor that is on has not traded in the run, in a sentence. */
export function whyIdle(actor: Actor, a: Account): string | null {
  if (a.trades !== '0') return null;
  const says = (name: string) => {
    const p = paramOf(actor, name);
    return p === undefined ? null : paramText(p);
  };
  if (actor.family === 'marketMaker') {
    if (a.openOrders === '0') return 'No trades yet: it has no quotes in the books.';
    if (a.quote === undefined)
      return 'Quotes, no trades yet: its books lack a price on the other side.';
    const { symbol, own, best } = a.quote;
    return own === best
      ? `Quotes, no trades yet: its quote in ${symbol} is the best one, ${own} bps from the mid price.`
      : `Quotes, no trades yet: its nearest quote is ${own} bps from the mid price of ${symbol}, and the best one is at ${best} bps.`;
  }
  const sent = count(a.orders);
  if (a.orders !== '0')
    return a.orders === '1'
      ? 'No trades yet: its one order was not filled.'
      : `No trades yet: none of its ${sent} orders was filled.`;
  if (a.edge !== undefined) {
    const above = showExact(value(a.edge.above), 3);
    return a.edge.best === null
      ? `Watching: the books have no price for a whole package. It trades above ${above} USDC after fees.`
      : `Watching: the best package leaves ${showExact(value(a.edge.best), 3)} USDC after fees; it trades above ${above}.`;
  }
  const every = says('One order every');
  if (every !== null) return `No orders yet: it sends one every ${every} on average.`;
  const past = says('Threshold');
  if (past !== null)
    return actor.kind === 'Value'
      ? `No orders yet: it waits for a price ${past} from the value it sees.`
      : `No orders yet: it waits for the price to move ${past}.`;
  return 'No orders yet.';
}

/** What the net delta of an account counts. */
export const netText = ({ hedges }: Account) =>
  hedges === undefined || hedges === null
    ? 'Net delta counts each option by its delta, and leaves out the XYZ held.'
    : 'Net delta counts each option by its delta, and the spot traded in this run. It is what the limit and the hedges go by.';

/** The accounts by number. */
export const accountsOf = (v: Venue | null): ReadonlyMap<number, Account> =>
  new Map((v?.accounts ?? []).map((a) => [a.id, a]));
