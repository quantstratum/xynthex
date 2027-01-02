// The roster of actors (crates/xynthex-scenarios/src/roster.rs): what the
// next runs start with, and the fields an administrator changes.
import {
  exact,
  exactAdd,
  exactMul,
  groupThousands,
  publishedFromWire,
  shiftPoint,
  showExact,
  wholeNumber,
  type Exact,
} from '../units';
import { call, sentence } from './api';
import { alsoNamed, byValue, type Actor, type Family, type RosterProblem } from './venue';

export type ActorType =
  | 'maker'
  | 'desk'
  | 'retail'
  | 'momentum'
  | 'meanReversion'
  | 'limit'
  | 'value'
  | 'parity'
  | 'relation';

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
    /** What it runs now, its changes included. */
    readonly actors: readonly Entry[];
  };
  /** What changed in the run under way; `null` for one that takes no change. */
  readonly live?: Changes | null;
  /** Why no run uses the saved actors, until others are saved. */
  readonly problem: RosterProblem | null;
  readonly limits: { readonly ordersPerSecond: number };
  /** An estimate for the next run; `base` is of the actors every run has. */
  readonly ordersPerSecond: { readonly all: number; readonly base: number };
}

/** The most actors a line names. */
const NAMED = 3;

/** An actor that a change of this run touched. */
export interface Standing {
  readonly id: string;
  readonly name: string;
  /** `changing`: its orders are being cancelled, or it has not started again yet. */
  readonly state: 'running' | 'off' | 'changing' | 'closing';
  /** XYZ of its positions still open, of those it had when it began to close. */
  readonly left: string;
  readonly of: string;
  readonly atOnce: boolean;
}

/** The changes of the run under way (roster.rs `Live`). */
export interface Changes {
  /** The run ended: it takes no more. */
  readonly over: boolean;
  /** How many it took. */
  readonly changes: number;
  readonly actors: readonly Standing[];
  /** Those asked for now that only the next run can take. */
  readonly waiting: readonly {
    readonly id: string;
    readonly name: string | null;
    readonly reason: string;
  }[];
}

export const readRoster = () => call<Roster>('GET', '/roster');
/**
 * Keeps `actors` for the next runs, and changes those of `now`, by id, in the
 * one under way. `null` goes back to the actors of the build.
 */
export const saveRoster = (
  revision: string,
  actors: readonly Entry[] | null,
  now: readonly string[] = [],
) => call<Roster>('PUT', '/roster', { revision, actors, ...(now.length === 0 ? {} : { now }) });
/** Closes at once what is left of an actor that is closing. */
export const closeNow = (revision: string, actor: string) =>
  call<Roster>('POST', '/roster/close', { revision, actor });

/** Whether the run under way takes changes. */
export const takesChanges = (roster: Roster | null): boolean => roster?.live?.over === false;
export const standingOf = (roster: Roster | null, id: string | null): Standing | null =>
  roster?.live?.actors.find((a) => a.id === id) ?? null;
/** Whether a change of this run is still on its way. */
export const isMoving = (roster: Roster | null): boolean =>
  roster?.live?.actors.some((a) => a.state === 'changing' || a.state === 'closing') ?? false;
/** Why what was asked of `id` for now waits for the next run. */
export const waitsOf = (roster: Roster | null, id: string | null): string | null => {
  const why = roster?.live?.waiting.find((w) => w.id === id)?.reason;
  return why === undefined ? null : sentence(why);
};

/**
 * What became of a change of `now` over the roster `before`: who has it, who
 * was not running, and who waits and why.
 */
export function takenText(roster: Roster, now: readonly string[], before: Roster): string {
  const waiting = roster.live?.waiting.filter((w) => now.includes(w.id)) ?? [];
  const done = now.filter((id) => !waiting.some((w) => w.id === id));
  // One removed has its name in the roster before only.
  const all = [
    ...roster.actors,
    ...roster.running.actors,
    ...before.actors,
    ...before.running.actors,
  ];
  const named = (ids: readonly string[]) =>
    ids.length > NAMED
      ? `${String(ids.length)} actors`
      : ids
          .map((id) => all.find((e) => e.id === id)?.name ?? standingOf(roster, id)?.name ?? id)
          .join(', ');
  const runs = (id: string) =>
    [before, roster].some((r) => r.running.actors.some((e) => e.id === id && e.enabled));
  const saved = (id: string) => roster.actors.some((e) => e.id === id);
  const idle = done.filter((id) => !runs(id));
  return [
    [done.filter(runs), () => 'changed in this run, and saved for the next ones.'] as const,
    [
      idle.filter(saved),
      (one: boolean) =>
        `saved for the next runs. ${one ? 'It is' : 'They are'} not running in this one.`,
    ] as const,
    [
      idle.filter((id) => !saved(id)),
      (one: boolean) => `removed. ${one ? 'It was' : 'They were'} not running in this run.`,
    ] as const,
  ]
    .filter(([ids]) => ids.length > 0)
    .map(([ids, what]) => `${named(ids)}: ${what(ids.length === 1)}`)
    .concat(
      waiting
        .slice(0, NAMED)
        .map((w) => `${w.name ?? w.id} waits for the next run. ${sentence(w.reason)}`),
      waiting.length > NAMED
        ? [`${String(waiting.length - NAMED)} more wait for the next run.`]
        : [],
    )
    .join(' ');
}
/** The ids of those that are not in this run as they are in `actors`. */
export const unlike = (roster: Roster, actors: readonly Entry[]): readonly string[] => {
  const all = new Map(roster.running.actors.map((e) => [e.id, e]));
  const is = new Map(actors.map((e) => [e.id, e]));
  return [...new Set([...all.keys(), ...is.keys()])].filter((id) => {
    const [a, b] = [all.get(id), is.get(id)];
    const on = a?.enabled === true;
    if (on !== (b?.enabled === true)) return true;
    return on && b !== undefined && !same(a, b);
  });
};

// ----- the fields -----

export interface Option {
  readonly value: string | number;
  readonly label: string;
}

/** A field as shown; the service's value is `shown × 10^shift`. */
export interface Field {
  /** What it moves and which way, where the name does not say it. */
  readonly hint?: string;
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

const hinted = (f: Field, hint: string): Field => ({ ...f, hint });
const REFILL = 'How long after a fill it puts back the orders that traded. 0: at once';
const skewHint = (at: string) =>
  `It lowers both quotes when it is long and raises them when it is short: by this much at ${at}`;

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

/** The most levels a side of a market maker (rfull.rs `MAX_MAKER_LEVELS`). */
const LEVELS = '250';

/** The most lots one holds, those past its limit included (rfull.rs `MAX_MAKER_LIMIT`). */
const MOST_LOTS = 1_000_000;

/** The fields of a market maker of several books, by the part they set. */
const LINEAR = [
  field('linear.levels', 'Levels a side', '', '1', LEVELS),
  field('linear.step', 'Step', 'ticks', '1', '10000'),
  field('linear.size', 'Size of a level', 'XYZ', '0.001', '1000', 0, true),
  field('linear.limit', 'Inventory limit a book', 'XYZ', '0.001', '1000', 0, true),
  field('linear.halfSpread', 'Half spread', 'bps', '0.01', '500', -4, true),
  hinted(
    field('linear.skew', 'Skew at the delta limit', 'bps', '0', '500', -4, true),
    skewHint('the delta limit'),
  ),
  field('linear.requoteMove', 'Requote move', 'bps', '0', '500', -4, true),
  hinted(field('linear.refillNs', 'Refill', 'ms', '0', '1000', 6), REFILL),
];
const OPTIONS = [
  field('options.size', 'Size', 'lots', '1', '1000'),
  field('options.limit', 'Inventory limit a series', 'lots', '1', '1000'),
  field('options.halfSpread', 'Half spread', 'bps', '0.01', '5000', -4, true),
  hinted(
    field('options.skew', 'Skew at the limits', 'bps', '0', '5000', -4, true),
    'Lowers both quotes when long, raises them when short: by this much at the limit of a series.',
  ),
  hinted(
    field('options.requoteMove', 'Requote move', 'bps', '0.01', '5000', -4, true),
    'Of the index, for every series. One whose own price moves by half its half spread requotes alone.',
  ),
  field('options.requoteNs', 'Requotes at least every', 's', '1', '60', 9),
];
const DELTA = [
  hinted(
    field('hedge.limit', 'Delta limit', 'XYZ', '0.001', '1000', 0, true),
    'Levels that would take the delta past it are not quoted',
  ),
];
const HEDGE = [
  field('hedge.band', 'Hedges past a delta of', 'XYZ', '0.001', '1000', 0, true),
  field('hedge.gapNs', 'Least time between hedges', 's', '1', '3600', 9),
];

export const FIELDS: Readonly<Record<ActorType, readonly Field[]>> = {
  desk: [...LINEAR, ...OPTIONS, ...DELTA, ...HEDGE],
  maker: [
    field('levels', 'Levels a side', '', '1', LEVELS),
    field('step', 'Step', 'ticks', '1', '10000'),
    field('size', 'Size', 'lots', '1', '1000000'),
    field('sizeStep', 'Size step', 'lots', '0', '1000'),
    field('halfSpread', 'Half spread', 'bps', '0.01', '500', -4, true),
    hinted(field('skew', 'Skew', 'bps', '0', '500', -4, true), skewHint('the inventory limit')),
    field('limit', 'Inventory limit', 'lots', '1', '1000000'),
    hinted(
      field('pastLimit', 'Lots past the limit', 'lots', '0', '999999'),
      'What it still takes once at the limit, without moving its quotes further. 0: it stops at the limit.',
    ),
    field('requoteMove', 'Requote move', 'bps', '0', '500', -4, true),
    hinted(field('refillNs', 'Refill', 'ms', '0', '1000', 6), REFILL),
    hinted(
      field('fairWeight', 'Weight of the fair price', '%', '0', '100', -2, true),
      'What it quotes around. 0: the mark. 100: the index with its carry. On spot both are the same.',
    ),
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
/** The books a market maker of several can quote. */
export const BOOKS_OF_DESK: readonly { readonly id: string; readonly label: string }[] = [
  { id: 'spot', label: 'XYZ spot' },
  { id: 'future', label: 'Every future' },
  { id: 'perpetual', label: 'XYZ-PERP' },
  { id: 'option', label: 'Options' },
];
/** Where it hedges. */
export const HEDGES: readonly Option[] = [
  { value: 'spot', label: 'XYZ spot' },
  { value: 'future', label: 'The nearest future' },
  { value: 'perpetual', label: 'XYZ-PERP' },
  { value: 'none', label: 'It does not hedge' },
];
/** The books of a new market maker: the last two make it one of several. */
export const NEW_BOOKS: readonly Option[] = [
  ...linear,
  { value: 'future', label: 'Every future' },
  { value: 'option', label: 'Options' },
  { value: 'several', label: 'Several books' },
];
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
  // The same to an administrator: its books say the rest.
  { id: 'desk', label: 'Market maker', family: 'marketMaker', prefix: 'mm-desk' },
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
const OPTION_SERIES = 640;
/** What following the mark of each series costs: roster.rs `OWN_MOVES`. */
const OWN_MOVES = 1_300_000_000;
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

// ----- a market maker of several books -----

export const booksOf = (c: Config): readonly string[] =>
  Array.isArray(c.books) ? c.books.filter((b): b is string => typeof b === 'string') : [];
export const onlyOptions = (books: readonly string[]) =>
  books.length === 1 && books[0] === 'option';
const quotesLinear = (books: readonly string[]) => books.some((b) => b !== 'option');

/** What a new one starts with, before its books are chosen. */
const DESK = {
  linear: {
    levels: 5,
    step: 5,
    size: '1',
    limit: '100',
    halfSpread: '0.00035',
    skew: '0.0005',
    requoteMove: '0.0001',
    refillNs: 100_000_000,
  },
  options: {
    size: 10,
    halfSpread: '0.015',
    skew: '0.015',
    limit: 200,
    requoteMove: '0.001',
    requoteNs: 5_000_000_000,
  },
  hedge: { book: 'future', band: '2', limit: '100', gapNs: 1_000_000_000 },
};
export const newDesk = (books: readonly string[]): Config =>
  withBooks({ type: 'desk', books: [], hedge: DESK.hedge }, books);
export const SEVERAL = ['spot', 'future', 'option'] as const;

/**
 * `c` with these books. The service wants the quoting of the linear books
 * exactly when one is chosen, and that of the options likewise.
 */
export function withBooks(c: Config, books: readonly string[]): Config {
  return {
    ...c,
    books: BOOKS_OF_DESK.map((b) => b.id).filter((b) => books.includes(b)),
    linear: quotesLinear(books) ? (c.linear ?? DESK.linear) : null,
    options: books.includes('option') ? (c.options ?? DESK.options) : null,
  };
}

/** The fields of `c` in their groups; those of a book it has not are not there. */
export function groupsOf(
  c: Config,
): readonly { readonly title: string | null; readonly fields: readonly Field[] }[] {
  if (c.type !== 'desk') return [{ title: null, fields: FIELDS[c.type] }];
  const books = booksOf(c);
  const hedges = valueAt(c, 'hedge.book') !== 'none';
  return [
    ...(quotesLinear(books) ? [{ title: 'Quotes on spot, futures and perp', fields: LINEAR }] : []),
    ...(books.includes('option') ? [{ title: 'Quotes on options', fields: OPTIONS }] : []),
    { title: 'Delta of all its books', fields: hedges ? [...DELTA, ...HEDGE] : DELTA },
  ];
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
  const v = valueAt(c, key);
  return typeof v === 'number' ? v : 0;
};
const textAt = (c: Config, key: string) => {
  const v = valueAt(c, key);
  return typeof v === 'string' ? v : '0';
};

/** The half spread of the maker each book always has (rfull.rs `LIQUID`). */
const baseSpread = (book: string) => (book === 'option' ? '0.02' : '0.0001');
/** The fields of `c` with a half spread, and the books each is for. */
const spreadKeys = (
  c: Config,
): readonly { readonly key: string; readonly books: readonly string[] }[] => {
  if (c.type === 'maker') return [{ key: 'halfSpread', books: [textAt(c, 'book')] }];
  if (c.type !== 'desk') return [];
  const books = booksOf(c);
  const linear = books.filter((b) => b !== 'option');
  return [
    ...(linear.length > 0 ? [{ key: 'linear.halfSpread', books: linear }] : []),
    ...(books.includes('option') ? [{ key: 'options.halfSpread', books: ['option'] }] : []),
  ];
};
/** Who quotes one of `books` with this half spread, of the active ones; `null` for nobody. */
function whoHas(
  roster: Roster,
  books: readonly string[],
  spread: string,
  but: string | null,
): string | null {
  if (books.some((b) => byValue(baseSpread(b), spread) === 0))
    return "the exchange's own market maker";
  const other = roster.actors.find(
    (e) =>
      e.enabled &&
      e.id !== but &&
      spreadKeys(e.actor).some(
        (s) =>
          s.books.some((b) => books.includes(b)) && byValue(textAt(e.actor, s.key), spread) === 0,
      ),
  );
  return other?.name ?? null;
}

/** This half spread, or the next one that is free on `books`. */
function freeSpread(
  roster: Roster,
  books: readonly string[],
  from: string,
  but: string | null,
): string {
  const step = books.includes('option') ? '0.0001' : '0.00001';
  let spread = from;
  while (whoHas(roster, books, spread, but) !== null)
    spread = shiftPoint(
      showExact(exactAdd(exact(publishedFromWire(spread)), exact(publishedFromWire(step))), 9),
      0,
    );
  return spread;
}

/** `c` with half spreads nobody has: a book takes no two makers with the same one. */
export const withFreeSpread = (roster: Roster, c: Config): Config =>
  spreadKeys(c).reduce(
    (to, { key, books }) => withValue(to, key, freeSpread(roster, books, textAt(c, key), null)),
    c,
  );

/** Whether `text` has at most `places` decimals that count. */
const within = (text: string, places: number) =>
  (/\.(\d*?)0*$/.exec(text)?.[1]?.length ?? 0) <= places;
const over = (a: string, b: string) => byValue(a, b) < 0;
const plain = (v: Exact) => showExact(v, 9).replaceAll(',', '');
const sum = (a: string, b: string) =>
  plain(exactAdd(exact(publishedFromWire(a)), exact(publishedFromWire(b))));

const times = (a: string, b: string) =>
  plain(exactMul(exact(publishedFromWire(a)), exact(publishedFromWire(b))));
const TURNS = 'One fill would move the quotes past the half spread: lower it, or raise the limit';

/**
 * What is wrong with a ladder that passes the 5 % price band of the venue at
 * the nominal price of 1,000, by the field to change: the farthest level
 * counts from the half spread and the skew (rfull.rs `MakerLayout::check`).
 */
function bandConflict(c: Config, part: '' | 'linear.', out: Map<string, string>): void {
  const quotes = sum(textAt(c, `${part}halfSpread`), textAt(c, `${part}skew`));
  if (over(quotes, '0.05')) {
    out.set(`${part}skew`, 'With the half spread, at most 500 bps');
    return;
  }
  // In ticks: one is a hundred thousandth of the nominal price.
  const room = wholeNumber(shiftPoint(quotes, 5).split('.')[0] ?? '') ?? 0;
  const rest = shiftPoint(quotes, 5).includes('.') ? 1 : 0;
  const step = numberAt(c, `${part}step`);
  const fit = Math.floor((5000 - room - rest) / step) + 1;
  if (numberAt(c, `${part}levels`) > fit)
    out.set(
      `${part}levels`,
      `The farthest passes 5% from the price: at most ${String(fit)} with this step`,
    );
}

/**
 * The lots the market makers of a future may hold between them, at least: with
 * less, who pushes its book has little against them, and the liquidations of
 * others pay for it (ADR 0014 section 4.2).
 */
const LEAST_INVENTORY = 250_000;
/** Those of the one each future always has (rfull.rs `agent_params`). */
const BASE_INVENTORY = 10_000;
/** The lots `c` may hold on each future, those past its limit too, 0 if it quotes none. One of several
    books has its limit in XYZ, and a lot of a future is 0.01 XYZ. */
const futureLimit = (c: Config): number =>
  c.type === 'maker' && c.book === 'future'
    ? numberAt(c, 'limit') + numberAt(c, 'pastLimit')
    : c.type === 'desk' && booksOf(c).includes('future')
      ? (wholeNumber(shiftPoint(textAt(c, 'linear.limit'), 2).split('.')[0] ?? '') ?? 0)
      : 0;
/** The same of all the active market makers of `actors`: of any one future, as each quotes every one. */
export const inventoryOf = (actors: readonly Entry[]): number =>
  actors.reduce((n, e) => n + (e.enabled ? futureLimit(e.actor) : 0), BASE_INVENTORY);

const WHY_LOW = `Under ${grouped(String(LEAST_INVENTORY))}, pushing the price of a future to liquidate others can pay.`;
/**
 * That the market makers of a future may hold too little, in the run under way
 * (`null` without one) or in the next one; `null` if neither.
 */
export function lowInventory(now: number | null, next: number, start = 'The'): string | null {
  const low = (n: number | null): n is number => n !== null && n < LEAST_INVENTORY;
  if (!low(now) && !low(next)) return null;
  const lots = (n: number) => `${grouped(String(n))} lots`;
  const sums = !low(next)
    ? `${lots(now ?? 0)} in this run`
    : !low(now)
      ? `${lots(next)} from the next run`
      : now === next
        ? lots(next)
        : `${lots(now)} in this run and ${lots(next)} from the next`;
  return `${start} inventory limits on each future, with the lots past them, add up to ${sums}. ${WHY_LOW}`;
}
/** Whether a save changed a market maker of the futures: from `was` to `now`, in the next run or in this one. */
export function changedInventory(was: Roster, now: Roster): boolean {
  const makers = (actors: readonly Entry[]) =>
    actors
      .filter((e) => futureLimit(e.actor) > 0)
      .map((e) => JSON.stringify(e))
      .sort()
      .join();
  return (
    makers(was.actors) !== makers(now.actors) ||
    makers(was.running.actors) !== makers(now.running.actors)
  );
}
/** The same once `e` is as typed, for the form of a market maker of the futures. */
export function lowInventoryWith(roster: Roster, e: Entry): string | null {
  const was = [...roster.actors, ...roster.running.actors].filter((a) => a.id === e.id);
  if (![e, ...was].some((a) => futureLimit(a.actor) > 0)) return null;
  const sum = (actors: readonly Entry[]) =>
    inventoryOf([...actors.filter((a) => a.id !== e.id), e]);
  return lowInventory(
    takesChanges(roster) ? sum(roster.running.actors) : null,
    sum(roster.actors),
    'With these settings, the',
  );
}

/** The rules between the fields of a market maker of several books (desks.rs). */
function deskConflicts(c: Config, out: Map<string, string>): void {
  const books = booksOf(c);
  const limit = textAt(c, 'hedge.limit');
  if (quotesLinear(books)) {
    // A lot is 1 XYZ on the perpetual, 0.01 on a future and 0.001 on spot.
    const [places, step] = books.includes('perpetual')
      ? [0, '1']
      : books.includes('future')
        ? [2, '0.01']
        : [3, '0.001'];
    const size = textAt(c, 'linear.size');
    const side = times(size, String(numberAt(c, 'linear.levels')));
    if (over(side, textAt(c, 'linear.limit')))
      out.set(
        'linear.limit',
        `At least one whole side: ${grouped(shiftPoint(side, 0))} XYZ. Or lower the levels or the size`,
      );
    for (const key of ['linear.size', 'linear.limit'])
      if (!within(textAt(c, key), places)) out.set(key, `In steps of ${step} XYZ on its books`);
    if (numberAt(c, 'linear.refillNs') % 1_000_000 !== 0)
      out.set('linear.refillNs', 'Whole milliseconds');
    if (!over(textAt(c, 'linear.halfSpread'), textAt(c, 'linear.requoteMove')))
      out.set('linear.requoteMove', 'Under the half spread');
    if (over(size, limit)) out.set('hedge.limit', 'At least the size of a level');
    bandConflict(c, 'linear.', out);
    const filled = times(
      size,
      String(books.reduce((n, b) => n + (b === 'option' ? 0 : b === 'future' ? FUTURES : 1), 0)),
    );
    if (over(times(textAt(c, 'linear.skew'), filled), times(textAt(c, 'linear.halfSpread'), limit)))
      out.set('linear.skew', TURNS);
  }
  if (books.includes('option')) {
    if (numberAt(c, 'options.limit') < numberAt(c, 'options.size'))
      out.set('options.limit', 'At least the size');
    if (over(sum(textAt(c, 'options.halfSpread'), textAt(c, 'options.skew')), '0.5'))
      out.set('options.skew', 'With the half spread, at most 5,000 bps');
  }
  if (books.includes('option')) {
    const turned = times(textAt(c, 'options.skew'), String(numberAt(c, 'options.size')));
    if (over(turned, times(textAt(c, 'options.halfSpread'), String(numberAt(c, 'options.limit')))))
      out.set('options.skew', TURNS);
  }
  if (!within(limit, 3)) out.set('hedge.limit', 'In steps of 0.001 XYZ');
  const hedge = valueAt(c, 'hedge.book');
  if (hedge === 'none') return;
  const band = textAt(c, 'hedge.band');
  const lot = hedge === 'perpetual' ? '1' : hedge === 'future' ? '0.01' : '0.001';
  if (over(band, limit)) out.set('hedge.band', 'At most the delta limit');
  else if (over(lot, band))
    out.set('hedge.band', `At least one lot of the book it hedges in: ${lot} XYZ`);
  else if (!within(band, 3)) out.set('hedge.band', 'In steps of 0.001 XYZ');
}

/** The orders a second of an actor, as the service counts them (roster.rs
    `orders_of`, in thousandths), and the field that sets them. */
function ordersOf(c: Config): {
  readonly key: string;
  readonly rate: number;
  /** Those of one level, where the levels set them. */
  readonly aLevel?: number;
} {
  // In thousandths, rounded down, as there.
  const every = (orders: number, gapNs: number) => Math.floor((orders * 1e12) / gapNs);
  // Every series at its interval, and those that follow their own marks in
  // between, more the tighter the quotes: at most all of them at every mark.
  const optionsOfDesk = (requoteNs: number, halfSpread: string) => {
    const parts = Math.max(1, wholeNumber(shiftPoint(halfSpread, 6).split('.')[0] ?? '') ?? 0);
    const all = (gapNs: number) => every(2 * OPTION_SERIES, gapNs);
    return Math.min(all(requoteNs) + Math.floor(OWN_MOVES / parts), all(1e9));
  };
  // An order of a taker, with the quotes it makes the market makers move.
  const taken = (orders: number, gapNs: number) => every(5 * orders, gapNs);
  const packages = (legs: number) => ({
    key: 'maxPackages',
    rate: Math.min(
      taken(legs, numberAt(c, 'scanNs')),
      taken(numberAt(c, 'maxPackages') * 2 * legs, 1200e9),
    ),
  });
  const booksIn = (books: readonly string[]) =>
    books.reduce((n, b) => n + (b === 'future' ? FUTURES : b === 'option' ? 0 : 1), 0);
  switch (c.type) {
    case 'maker':
      return {
        key: 'levels',
        rate: every(2 * numberAt(c, 'levels') * booksIn([textAt(c, 'book')]), 1e9),
        aLevel: every(2 * booksIn([textAt(c, 'book')]), 1e9),
      };
    case 'desk': {
      const books = booksOf(c);
      const linear = quotesLinear(books)
        ? every(2 * numberAt(c, 'linear.levels') * booksIn(books), 1e9)
        : 0;
      const options = books.includes('option')
        ? optionsOfDesk(numberAt(c, 'options.requoteNs'), textAt(c, 'options.halfSpread'))
        : 0;
      return linear > options
        ? { key: 'linear.levels', rate: linear + options, aLevel: every(2 * booksIn(books), 1e9) }
        : { key: 'options.requoteNs', rate: linear + options };
    }
    case 'retail':
    case 'value':
      return { key: 'meanGapNs', rate: taken(1, numberAt(c, 'meanGapNs')) };
    case 'limit':
      return { key: 'meanGapNs', rate: taken(2, numberAt(c, 'meanGapNs')) };
    case 'momentum':
    case 'meanReversion':
      return { key: 'cooldownNs', rate: taken(1, Math.max(numberAt(c, 'cooldownNs'), 1e9)) };
    case 'parity':
      return packages(3);
    case 'relation':
      return packages(2);
  }
}

/** The same of all the active actors of `actors` together. */
export const ordersASecond = (roster: Roster, actors: readonly Entry[]): number =>
  roster.ordersPerSecond.base +
  Math.ceil(actors.filter((e) => e.enabled).reduce((n, e) => n + ordersOf(e.actor).rate, 0) / 1000);

/**
 * The orders a second to cut before a run uses the saved actors: 0 when that
 * is not the problem. An actor at fault comes first: what it sends may be
 * what is wrong with it.
 */
export const toCut = ({ problem, ...roster }: Roster): number =>
  problem === null || problem.file === true || problem.actor !== undefined
    ? 0
    : Math.max(0, roster.ordersPerSecond.all - roster.limits.ordersPerSecond);

/** The orders a second the saved actors send less without those `gone`. */
export const cutBy = (roster: Roster, gone: (e: Entry) => boolean): number =>
  ordersASecond(roster, roster.actors) -
  ordersASecond(
    roster,
    roster.actors.filter((e) => !gone(e)),
  );

/** How to cut `cut` orders a second in one change: a smaller one is refused. */
function howToCut(roster: Roster, cut: number): string {
  if (roster.actors.some((e) => cutBy(roster, (a) => a === e) >= cut))
    return 'Deactivate or change one that sends that many, or deactivate several together, or go back to factory settings.';
  // The page selects actors of one family at a time.
  const families = new Set(TYPES.map((t) => t.family));
  const enough = Array.from(families).some(
    (f) => cutBy(roster, (e) => typeOf(e.actor)?.family === f) >= cut,
  );
  return enough
    ? 'One alone is not enough: select several and deactivate them together, or go back to factory settings.'
    : 'No family of actors sends that many: go back to factory settings.';
}

/**
 * That no run uses the saved actors, why, and the way out; the name of the
 * actor at fault, when it is one, goes between the two texts.
 */
export function problemText(
  roster: Roster,
  { reason, file, actor }: RosterProblem,
): readonly [before: string, after: string] {
  const why = sentence(reason);
  // Those of the page are the factory ones.
  if (file === true)
    return [
      `${why} This run has the factory ones, and so will the next ones. Save a change to the actors below, or go back to factory settings.`,
      '',
    ];
  const start =
    'No run will use the saved actors until this is fixed: this one has the factory ones.';
  const cut = toCut(roster);
  if (cut > 0) {
    const all = grouped(String(roster.ordersPerSecond.all));
    const most = grouped(String(roster.limits.ordersPerSecond));
    return [
      `${start} The saved ones would send about ${all} orders a second and the most is ${most}: ${grouped(String(cut))} too many. ${howToCut(roster, cut)}`,
      '',
    ];
  }
  return actor === undefined
    ? [`${start} ${why} Change the actors, or go back to factory settings.`, '']
    : [
        `${start} The problem is in `,
        `${alsoNamed(actor)}. ${why} Change or remove it, or go back to factory settings.`,
      ];
}

/**
 * What the service refuses of parameters that are right one by one, by the
 * key of the field to change (roster.rs, rfull.rs and takers.rs).
 */
export function conflictsOf(
  roster: Roster,
  c: Config,
  but: string | null,
  copies = 1,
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
    // A roster saved before the field has none.
    const past = 'pastLimit' in c ? numberAt(c, 'pastLimit') : 0;
    const most = numberAt(c, 'limit') + past;
    if (most > MOST_LOTS)
      out.set('pastLimit', `With the inventory limit, at most ${grouped(String(MOST_LOTS))} lots`);
    if (side > most)
      out.set(
        'limit',
        `${past > 0 ? 'With the lots past it, at' : 'At'} least one whole side: ${grouped(String(side))} lots. Or lower the levels or the size`,
      );
    if (numberAt(c, 'refillNs') % 1_000_000 !== 0) out.set('refillNs', 'Whole milliseconds');
    if (byValue(textAt(c, 'requoteMove'), textAt(c, 'halfSpread')) <= 0)
      out.set('requoteMove', 'Under the half spread');
    bandConflict(c, '', out);
  }
  if (c.type === 'desk') deskConflicts(c, out);
  // One that is off is in no book, and sends nothing.
  if (roster.actors.some((e) => e.id === but && !e.enabled)) return out;
  const mine = Array.from({ length: copies }, () => ({
    id: '',
    name: '',
    enabled: true,
    actor: c,
  }));
  const orders = ordersASecond(roster, [...roster.actors.filter((e) => e.id !== but), ...mine]);
  const most = roster.limits.ordersPerSecond;
  const { key: sets, rate, aLevel = 0 } = ordersOf(c);
  if (orders > most && !out.has(sets)) {
    // What the others leave, in levels: what to lower to.
    const fit =
      aLevel === 0
        ? 0
        : numberAt(c, sets) - Math.ceil(((orders - most) * 1000) / (aLevel * copies));
    const way =
      aLevel === 0
        ? ''
        : fit < 1
          ? `. ${copies > 1 ? 'They send' : 'It sends'} ${grouped(String(Math.ceil((rate * copies) / 1000)))}: deactivate others first`
          : `. At most ${String(fit)} levels fit`;
    out.set(
      sets,
      `All active actors together would send about ${grouped(String(orders))} orders a second: the most is ${grouped(String(most))}${way}`,
    );
  }
  for (const { key, books } of spreadKeys(c)) {
    const spread = textAt(c, key);
    const who = whoHas(roster, books, spread, but);
    if (who === null) continue;
    const free = shiftPoint(freeSpread(roster, books, spread, but), 4);
    const where = books.length === 1 ? 'this book' : 'one of its books';
    out.set(key, `Taken on ${where} by ${who}: ${free} is free`);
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
  const books = booksOf(c);
  const weights = [
    ['spot', 'Spot'],
    ['future', 'Futures'],
    ['perpetual', 'Perp'],
    ['option', 'Options'],
  ] as const;
  return weights
    .filter(([key]) => (c.type === 'desk' ? books.includes(key) : c[key] !== 0))
    .map(([, label]) => label)
    .join(', ');
}

const same = (a: Entry, b: Entry) =>
  a.name === b.name && JSON.stringify(a.actor) === JSON.stringify(b.actor);

/** The actors that come, go or change from `from` to `to`, a few by name. */
export function differences(
  from: readonly Entry[],
  to: readonly Entry[],
): readonly (readonly [string, string])[] {
  const row = (label: string, of: readonly Entry[]) => {
    const names = of.slice(0, NAMED).map((e) => e.name);
    const more = of.length - names.length;
    if (more > 0) names.push(`${grouped(String(more))} more`);
    return of.length === 0 ? [] : [[label, names.join(', ')] as const];
  };
  const was = new Map(from.map((e) => [e.id, e]));
  const is = new Set(to.map((e) => e.id));
  const kept = (e: Entry) => was.get(e.id);
  return [
    ...row(
      'Added',
      to.filter((e) => kept(e) === undefined),
    ),
    ...row(
      'Removed',
      from.filter((e) => !is.has(e.id)),
    ),
    ...row(
      'Changed',
      to.filter((e) => {
        const old = kept(e);
        return old !== undefined && (old.enabled !== e.enabled || !same(old, e));
      }),
    ),
  ];
}

/** The type by the name the form gives it, also for what the run started with. */
const kindOf = (kind: string, c: Config | undefined) =>
  (c === undefined ? undefined : typeOf(c)?.label) ??
  (kind === 'Linear' || kind === 'Desk' || kind === 'Options' ? 'Market maker' : kind);

/** What is said of one removed from this run too: the next one changes nothing. */
export const GONE = 'Removed';

export function linesOf(actors: readonly Actor[], roster: Roster | null): readonly Line[] {
  const next = new Map((roster?.actors ?? []).map((e) => [e.id, e]));
  const ran = new Map((roster?.running.actors ?? []).map((e) => [e.id, e]));
  // While no run uses the saved actors, the next one changes nothing.
  const when = (roster?.problem ?? null) === null ? 'next run' : 'once fixed';
  const change = (id: string): string | null => {
    const e = next.get(id);
    const was = ran.get(id);
    if (roster === null) return null;
    // Stopped in this run already, an actor has nothing left to change.
    const on = was?.enabled === true;
    if (e === undefined) return on ? `Removed ${when}` : GONE;
    if (!e.enabled) return on ? `Off ${when}` : null;
    if (!on) return `Starts ${when}`;
    return same(e, was) ? null : `Changed ${when}`;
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
        change: e.enabled ? `Starts ${when}` : null,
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
  const options = c.type === 'desk' && onlyOptions(booksOf(c));
  const start = options ? 'mm-options' : `${typeOf(c)?.prefix ?? 'actor'}${book}`;
  const names: string[] = [];
  // The first maker of each book is the one every run has; none is of several.
  for (let n = c.type === 'desk' && !options ? 1 : 2; names.length < count; n += 1) {
    const name = `${start}-${String(n)}`;
    if (!taken.has(name)) names.push(name);
  }
  return names;
}
