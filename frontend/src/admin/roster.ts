// The roster of actors (crates/xynthex-scenarios/src/roster.rs): what the
// next runs start with, and the fields an administrator changes.
import {
  exact,
  exactAdd,
  groupThousands,
  publishedFromWire,
  shiftPoint,
  showExact,
  wholeNumber,
} from '../units';
import { call } from './api';
import { byValue, type Actor, type Family } from './venue';

export type ActorType =
  'maker' | 'retail' | 'momentum' | 'meanReversion' | 'limit' | 'value' | 'parity' | 'relation';

/** An actor's parameters as the service keeps them. */
export interface Config {
  readonly type: ActorType;
  readonly [field: string]: unknown;
}

export interface Entry {
  readonly id: string;
  readonly name: string;
  readonly enabled: boolean;
  readonly actor: Config;
}

export interface Roster {
  readonly revision: string;
  readonly source: 'stored' | 'factory';
  /** What the next run starts with. */
  readonly actors: readonly Entry[];
  readonly factory: readonly Entry[];
  readonly running: {
    readonly revision: string;
    readonly source: 'stored' | 'factory';
    readonly actors: readonly Entry[];
  };
  /** Why the saved actors were not used by this run. */
  readonly problem: string | null;
}

export const readRoster = () => call<Roster>('GET', '/roster');
/** `null` goes back to the actors of the build. */
export const saveRoster = (revision: string, actors: readonly Entry[] | null) =>
  call<Roster>('PUT', '/roster', { revision, actors });

// ----- the fields -----

export interface Option {
  readonly value: string | number;
  readonly label: string;
}

/** A field as shown; the service's value is `shown × 10^shift`. */
export interface Field {
  /** The parameter, or `group.parameter`. */
  readonly key: string;
  readonly label: string;
  readonly unit: string;
  readonly shift: number;
  /** The service keeps it as text: it may have decimals. */
  readonly decimal: boolean;
  readonly min: string;
  readonly max: string;
}

const field = (
  key: string,
  label: string,
  unit: string,
  min: string,
  max: string,
  shift = 0,
  decimal = false,
): Field => ({ key, label, unit, min, max, shift, decimal });

const lots = [
  field('minLots', 'Smallest order', 'lots', '1', '1000000'),
  field('maxLots', 'Largest order', 'lots', '1', '1000000'),
];
const position = field('maxPosition', 'Largest position', 'lots', '1', '100000000');
const gap = field('meanGapNs', 'One order every', 'ms', '50', '86400000', 6);
const buys = field('buyPerMille', 'Buys', '%', '0', '100', 1);
const latencies = [
  field('marketData.floorNs', 'Market data latency', 'us', '0', '1000000', 3),
  field('marketData.meanNs', 'Market data latency, random part', 'us', '0', '1000000', 3),
  field('ordersNs', 'Order latency', 'us', '0.001', '1000000', 3),
  field('reports.floorNs', 'Report latency', 'us', '0', '1000000', 3),
  field('reports.meanNs', 'Report latency, random part', 'us', '0', '1000000', 3),
];
const packages = [
  field('tau', 'Least edge per package', 'USDC', '0', '1000000', 0, true),
  field('package', 'Package', 'XYZ', '0.1', '100', 0, true),
  field('deadlineNs', 'Deadline', 'ms', '1', '86400000', 6),
  field('scanNs', 'Looks every', 'ms', '1', '86400000', 6),
  field('maxPackages', 'Packages a run, at most', '', '1', '1000'),
];
const signal = [
  field('lookback', 'Lookback', 'samples', '1', '3600'),
  field('thresholdBps', 'Threshold', 'bps', '1', '10000'),
  field('cooldownNs', 'Cooldown', 's', '0', '86400', 9),
  ...lots,
  position,
];

export const FIELDS: Readonly<Record<ActorType, readonly Field[]>> = {
  maker: [
    field('levels', 'Levels a side', '', '1', '128'),
    field('step', 'Step', 'ticks', '1', '10000'),
    field('size', 'Size', 'lots', '1', '1000000'),
    field('sizeStep', 'Size step', 'lots', '0', '1000'),
    field('halfSpread', 'Half spread', 'bps', '0.01', '500', -4, true),
    field('skew', 'Skew', 'bps', '0', '500', -4, true),
    field('limit', 'Inventory limit', 'lots', '1', '1000000'),
    field('requoteMove', 'Requote move', 'bps', '0', '500', -4, true),
    field('refillNs', 'Refill', 'ms', '0', '1000', 6),
  ],
  retail: [
    gap,
    buys,
    ...lots,
    field('spot', 'Weight of spot', '', '0', '100'),
    field('perpetual', 'Weight of the perpetual', '', '0', '100'),
    field('future', 'Weight of each future', '', '0', '100'),
    field('option', 'Weight of each option', '', '0', '100'),
  ],
  momentum: signal,
  meanReversion: signal,
  limit: [
    gap,
    buys,
    ...lots,
    field('gtcPerMille', 'Orders that rest', '%', '0', '100', 1),
    field('timeoutNs', 'Rests for', 's', '0.001', '86400', 9),
    field('improveTicks', 'Improves the price by, at most', 'ticks', '0', '10000'),
    field('maxOutstanding', 'Orders at once, at most', '', '1', '64'),
    position,
    field('bandBps', 'Farthest from the mark', 'bps', '1', '500'),
  ],
  value: [
    { ...gap, label: 'Looks every' },
    field('delayNs', 'Value seen late by', 'ms', '0', '60000', 6),
    field('noiseBps', 'Error of what it sees', 'bps', '0', '1000'),
    field('weight', 'Weight of what it sees', '%', '0.1', '100', 1),
    field('thresholdBps', 'Threshold', 'bps', '1', '10000'),
    field('exitBps', 'Closes at', 'bps', '0', '9999'),
    ...lots,
    position,
  ],
  parity: [...packages, ...latencies],
  relation: [
    ...packages,
    field('slippage', 'Slippage', 'ticks', '0', '10000'),
    field('basisIntervals', 'Funding intervals held', '', '1', '1000'),
    ...latencies,
  ],
};

const linear: readonly Option[] = [
  { value: 'spot', label: 'XYZ spot' },
  { value: 'perpetual', label: 'XYZ-PERP' },
];
/** What an actor works on, when it is one of a few. */
export const CHOICES: Readonly<
  Partial<
    Record<
      ActorType,
      { readonly key: string; readonly label: string; readonly options: readonly Option[] }
    >
  >
> = {
  maker: {
    key: 'book',
    label: 'Book',
    options: [...linear, { value: 'future', label: 'Every future' }],
  },
  momentum: { key: 'book', label: 'Book', options: linear },
  meanReversion: { key: 'book', label: 'Book', options: linear },
  limit: { key: 'book', label: 'Book', options: linear },
  value: { key: 'book', label: 'Book', options: linear },
  parity: {
    key: 'rank',
    label: 'Options of',
    options: [0, 1, 2, 3, 4].map((n) => ({ value: n, label: `Future ${String(n + 1)}` })),
  },
};
export const RELATIONS: readonly { readonly id: string; readonly label: string }[] = [
  { id: 'cashAndCarry', label: 'Cash and carry' },
  { id: 'perpBasis', label: 'Perp basis' },
  { id: 'calendar', label: 'Calendar' },
];

export const TYPES: readonly {
  readonly id: ActorType;
  readonly label: string;
  readonly family: Family;
  /** How the names of its actors start. */
  readonly prefix: string;
}[] = [
  { id: 'maker', label: 'Market maker', family: 'marketMaker', prefix: 'mm' },
  { id: 'parity', label: 'Put call parity', family: 'arbitrageur', prefix: 'arb-parity' },
  { id: 'relation', label: 'Relations', family: 'arbitrageur', prefix: 'arb-relation' },
  { id: 'retail', label: 'Retail', family: 'retail', prefix: 'retail' },
  { id: 'momentum', label: 'Momentum', family: 'taker', prefix: 'momentum' },
  { id: 'meanReversion', label: 'Mean reversion', family: 'taker', prefix: 'reversion' },
  { id: 'limit', label: 'Limit orders', family: 'taker', prefix: 'limit' },
  { id: 'value', label: 'Value', family: 'taker', prefix: 'value' },
];
/** The futures listed at once: a market maker of "Every future" is one actor on each. */
const FUTURES = 5;
export const actorsOf = (e: Entry) =>
  e.actor.type === 'maker' && e.actor.book === 'future' ? FUTURES : 1;

const typeOf = (c: Config) => TYPES.find((t) => t.id === c.type);

const record = (v: unknown) =>
  typeof v === 'object' && v !== null ? (v as Readonly<Record<string, unknown>>) : {};

export function valueAt(c: Config, key: string): unknown {
  const [first = '', then] = key.split('.');
  return then === undefined ? c[first] : record(c[first])[then];
}
export function withValue(c: Config, key: string, v: unknown): Config {
  const [first = '', then] = key.split('.');
  return { ...c, [first]: then === undefined ? v : { ...record(c[first]), [then]: v } };
}

/** The parameter as typed in its field. */
export function shownOf(c: Config, f: Field): string {
  const v = valueAt(c, f.key);
  return typeof v === 'string' || typeof v === 'number' ? shiftPoint(String(v), -f.shift) : '';
}
/** The same of a value kept as text; `null` if it is not a plain number. */
export const plainOf = (kept: string, f: Field): string | null =>
  /^\d+(\.\d+)?$/.test(kept) ? shiftPoint(kept, -f.shift) : null;

const grouped = (text: string) => {
  const [whole = '', part] = text.split('.');
  return part === undefined ? groupThousands(whole) : `${groupThousands(whole)}.${part}`;
};
export const withUnit = (text: string, f: Field) => `${grouped(text)} ${f.unit}`.trimEnd();

/** What was typed as the service keeps it, or what is wrong with it. */
export function parse(
  f: Field,
  typed: string,
): { readonly value: string | number } | { readonly problem: string } {
  const near = typed.trim();
  // A comma only parts thousands: "0,7" is not 07.
  if (near.includes(',') && !/^[1-9]\d{0,2}(,\d{3})+(\.\d+)?$/.test(near))
    return { problem: 'Use a point for decimals' };
  const text = near.replaceAll(',', '');
  const range = `From ${grouped(f.min)} to ${withUnit(f.max, f)}`;
  if (!/^\d{1,12}(\.\d{1,9})?$/.test(text)) return { problem: range };
  if (byValue(f.min, text) < 0 || byValue(text, f.max) < 0) return { problem: range };
  const kept = shiftPoint(text, f.shift);
  if (f.decimal) return { value: kept };
  const whole = wholeNumber(kept);
  return whole === null ? { problem: 'Fewer decimals' } : { value: whole };
}

const numberAt = (c: Config, key: string) => {
  const v = c[key];
  return typeof v === 'number' ? v : 0;
};
const textAt = (c: Config, key: string) => {
  const v = c[key];
  return typeof v === 'string' ? v : '0';
};

/** The half spread of the maker each book always has (rfull.rs `LIQUID`). */
const BASE_SPREAD = '0.0001';
/** The half spreads the other active makers of the same book have. */
const spreadsOf = (roster: Roster, c: Config, but: string | null) => [
  BASE_SPREAD,
  ...roster.actors
    .filter((e) => e.enabled && e.id !== but && e.actor.type === 'maker' && e.actor.book === c.book)
    .map((e) => textAt(e.actor, 'halfSpread')),
];
const hasSpread = (all: readonly string[], spread: string) =>
  all.some((s) => byValue(s, spread) === 0);

/** The half spread of `c`, or the next one that is free on its book. */
function freeSpread(roster: Roster, c: Config, but: string | null): string {
  const taken = spreadsOf(roster, c, but);
  let spread = textAt(c, 'halfSpread');
  while (hasSpread(taken, spread))
    spread = shiftPoint(
      showExact(exactAdd(exact(publishedFromWire(spread)), exact(publishedFromWire('0.00001'))), 9),
      0,
    );
  return spread;
}

/** `c` with a half spread nobody has: a book takes no two makers with the same one. */
export const withFreeSpread = (roster: Roster, c: Config): Config =>
  c.type === 'maker' ? withValue(c, 'halfSpread', freeSpread(roster, c, null)) : c;

/**
 * What the service refuses of parameters that are right one by one, by the
 * key of the field to change (roster.rs, rfull.rs and takers.rs).
 */
export function conflictsOf(
  roster: Roster,
  c: Config,
  but: string | null,
): ReadonlyMap<string, string> {
  const out = new Map<string, string>();
  const above = (key: string, floor: string, why: string) => {
    if (key in c && floor in c && numberAt(c, key) < numberAt(c, floor)) out.set(key, why);
  };
  above('maxLots', 'minLots', 'At least the smallest order');
  above('maxPosition', 'maxLots', 'At least the largest order');
  if (c.type === 'value' && numberAt(c, 'exitBps') >= numberAt(c, 'thresholdBps'))
    out.set('exitBps', 'Under the threshold');
  if (c.type === 'retail' && numberAt(c, 'spot') === 0 && numberAt(c, 'perpetual') === 0)
    out.set('spot', 'Spot or the perpetual needs a weight');
  if ('package' in c && !/^\d+(\.\d0*)?$/.test(textAt(c, 'package')))
    out.set('package', 'In steps of 0.1');
  // Both legs trade whole lots, and one of the perpetual is 1 XYZ: with less
  // it never trades (roster.rs `idle`). The other relations go by 0.01.
  else if (
    c.type === 'relation' &&
    Array.isArray(c.relations) &&
    c.relations.includes('perpBasis') &&
    !/^\d+(\.0*)?$/.test(textAt(c, 'package'))
  )
    out.set('package', 'Perp basis trades in steps of 1 XYZ');
  if (c.type === 'maker') {
    const n = numberAt(c, 'levels');
    const side = n * numberAt(c, 'size') + (numberAt(c, 'sizeStep') * n * (n - 1)) / 2;
    if (side > numberAt(c, 'limit'))
      out.set('limit', `At least one whole side: ${grouped(String(side))} lots`);
    if (numberAt(c, 'refillNs') % 1_000_000 !== 0) out.set('refillNs', 'Whole milliseconds');
    const spread = textAt(c, 'halfSpread');
    if (byValue(textAt(c, 'requoteMove'), spread) <= 0)
      out.set('requoteMove', 'Under the half spread');
    // One that is off is in no book.
    const off = roster.actors.some((e) => e.id === but && !e.enabled);
    if (!off && hasSpread(spreadsOf(roster, c, but), spread)) {
      const other = roster.actors.find(
        (e) =>
          e.enabled &&
          e.id !== but &&
          e.actor.type === 'maker' &&
          e.actor.book === c.book &&
          byValue(textAt(e.actor, 'halfSpread'), spread) === 0,
      );
      const free = shiftPoint(freeSpread(roster, c, but), 4);
      const who = other?.name ?? "the exchange's own market maker";
      out.set('halfSpread', `Taken on this book by ${who}: ${free} is free`);
    }
  }
  return out;
}

// ----- the actors of the page -----

/** One line of the table: an actor of this run, or one that is not in it. */
export interface Line {
  readonly key: string;
  readonly name: string;
  readonly family: Family;
  readonly kind: string;
  readonly book: string;
  /** In this run. */
  readonly actor: Actor | null;
  /** In the next one; `null` for one every run has, or one removed. */
  readonly entry: Entry | null;
  /** What the next run changes. */
  readonly change: string | null;
}

export function bookOf(c: Config): string {
  const choice = CHOICES[c.type];
  if (choice !== undefined) {
    const label = choice.options.find((o) => o.value === c[choice.key])?.label ?? '—';
    return c.type === 'parity' ? `${label} and its options` : label;
  }
  if (c.type === 'relation') {
    const has = Array.isArray(c.relations) ? c.relations : [];
    return RELATIONS.filter((r) => has.includes(r.id))
      .map((r) => r.label)
      .join(', ');
  }
  const weights = [
    ['spot', 'Spot'],
    ['future', 'Futures'],
    ['perpetual', 'Perp'],
    ['option', 'Options'],
  ] as const;
  return weights
    .filter(([key]) => c[key] !== 0)
    .map(([, label]) => label)
    .join(', ');
}

const same = (a: Entry, b: Entry) =>
  a.name === b.name && JSON.stringify(a.actor) === JSON.stringify(b.actor);

/** The type by the name the form gives it, also for what the run started with. */
const kindOf = (kind: string, c: Config | undefined) =>
  (c === undefined ? undefined : typeOf(c)?.label) ?? (kind === 'Linear' ? 'Market maker' : kind);

export function linesOf(actors: readonly Actor[], roster: Roster | null): readonly Line[] {
  const next = new Map((roster?.actors ?? []).map((e) => [e.id, e]));
  const ran = new Map((roster?.running.actors ?? []).map((e) => [e.id, e]));
  const change = (id: string): string | null => {
    const e = next.get(id);
    const was = ran.get(id);
    if (roster === null) return null;
    if (e === undefined) return 'Removed next run';
    if (!e.enabled) return 'Off next run';
    return was !== undefined && same(e, was) ? null : 'Changed next run';
  };
  const running = actors.map((a): Line => {
    const { name, family, kind, book, entry } = a;
    const of = entry === undefined ? null : (next.get(entry) ?? null);
    return {
      key: String(a.id),
      name,
      family,
      kind: kindOf(kind, (entry === undefined ? undefined : ran.get(entry))?.actor),
      book,
      actor: a,
      entry: of,
      change: entry === undefined ? null : change(entry),
    };
  });
  const here = new Set(actors.map((a) => a.entry));
  const others = (roster?.actors ?? [])
    .filter((e) => !here.has(e.id))
    .map((e): Line => {
      const type = typeOf(e.actor);
      return {
        key: e.id,
        name: e.name,
        family: type?.family ?? 'taker',
        kind: type?.label ?? '',
        book: bookOf(e.actor),
        actor: null,
        entry: e,
        change: e.enabled ? 'Starts next run' : null,
      };
    });
  return [...running, ...others];
}

/** `count` names nobody has, for new actors like `c`. */
export function freeNames(roster: Roster, c: Config, count: number): readonly string[] {
  const all = [...roster.actors, ...roster.running.actors, ...roster.factory];
  const taken = new Set(all.flatMap((e) => [e.id, e.name]));
  const books: Readonly<Record<string, string>> = {
    spot: '-spot',
    perpetual: '-perp',
    future: '-fut',
  };
  const book = c.type === 'maker' && typeof c.book === 'string' ? (books[c.book] ?? '') : '';
  const start = `${typeOf(c)?.prefix ?? 'actor'}${book}`;
  const names: string[] = [];
  // The first maker of each book is the one every run has.
  for (let n = 2; names.length < count; n += 1) {
    const name = `${start}-${String(n)}`;
    if (!taken.has(name)) names.push(name);
  }
  return names;
}
