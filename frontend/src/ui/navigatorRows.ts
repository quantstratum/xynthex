import type { Instrument } from '../store/market';
import { formatSimTime } from '../units';

export type NavRow =
  | { readonly kind: 'header'; readonly label: string; readonly count: number }
  | { readonly kind: 'instrument'; readonly instrument: Instrument };

function product(i: Instrument): string {
  if (typeof i.kind !== 'string') return `Other (${i.kind.unknown})`;
  if (i.kind === 'Option') {
    // Grouped by the definition's expiry, never by parsing the symbol.
    // `Options · 2027-03-26`: the expiry as a date, not `20270326`.
    return `Options · ${formatSimTime(i.expiry).slice(0, 10)}`;
  }
  return { Spot: 'Spot', Future: 'Futures', Perpetual: 'Perpetual' }[i.kind];
}

/** The months by their two digits in a date, with their names. */
const MONTH_NAMES: Readonly<Record<string, string>> = {
  '01': 'JANUARY',
  '02': 'FEBRUARY',
  '03': 'MARCH',
  '04': 'APRIL',
  '05': 'MAY',
  '06': 'JUNE',
  '07': 'JULY',
  '08': 'AUGUST',
  '09': 'SEPTEMBER',
  '10': 'OCTOBER',
  '11': 'NOVEMBER',
  '12': 'DECEMBER',
};

/** The words of each kind (and option side) a search token can name. */
const KIND_WORDS: Readonly<Record<string, readonly string[]>> = {
  Spot: ['SPOT'],
  Future: ['FUT', 'FUTURE', 'FUTURES'],
  Perpetual: ['PERP', 'PERPS', 'PERPETUAL', 'PERPETUALS'],
  Option: ['OPT', 'OPTION', 'OPTIONS'],
  Call: ['C', 'CALL', 'CALLS'],
  Put: ['P', 'PUT', 'PUTS'],
};

/** A decimal without trailing zeros: `1000.50` is `1000.5`, `1000.0` is `1000`. */
function plainDecimal(d: string): string {
  return d.includes('.') ? d.replace(/0+$/, '').replace(/\.$/, '') : d;
}

/**
 * The query's tokens: split on spaces, dashes and slashes, upper case,
 * empty ones dropped. A strike is read as the chain writes it (QA N168):
 * `1,300.00` is `1300`, and `1300C` the strike and its side.
 */
export function searchTokens(query: string): string[] {
  return query
    .toUpperCase()
    .replace(/(\d),(?=\d)/g, '$1')
    .replace(/(^|[\s\-–—/])(\d+(?:\.\d+)?)([CP])(?=$|[\s\-–—/])/g, '$1$2 $3')
    .split(/[\s\-–—/]+/)
    .filter((t) => t !== '')
    .map((t) => (/^\d+\.\d+$/.test(t) ? plainDecimal(t) : t));
}

/**
 * Every word a search token can match for `i`, upper case: the symbol's
 * parts, the underlying and quote, the kind's aliases (c / call, p / put,
 * perp, fut, spot, option), the strike, and the expiry as YYYYMMDD, year,
 * month (number, short and long name) and day (with and without its zero).
 * From the definition's fields, never by parsing the symbol.
 */
export function instrumentWords(i: Instrument): string[] {
  const words = i.symbol.toUpperCase().split(/[\s-]+/);
  // The symbol typed without its dashes: `XYZUSDC`.
  words.push(words.join(''));
  if (i.underlying !== undefined) words.push(i.underlying.toUpperCase());
  if (i.quote !== undefined) words.push(i.quote.toUpperCase());
  const kind = typeof i.kind === 'string' ? i.kind : null;
  if (kind !== null) words.push(...(KIND_WORDS[kind] ?? []));
  if (kind === 'Option') {
    if (typeof i.putCall === 'string') words.push(...(KIND_WORDS[i.putCall] ?? []));
    words.push(plainDecimal(i.strike));
  }
  if ((kind === 'Option' || kind === 'Future') && i.expiry > 0n) {
    // `YYYY-MM-DD`, UTC: the date the chain and the navigator show.
    const date = formatSimTime(i.expiry).slice(0, 10);
    const [y = '', m = '', d = ''] = date.split('-');
    const month = MONTH_NAMES[m];
    words.push(`${y}${m}${d}`, y, m, d, d.replace(/^0/, ''));
    if (month !== undefined) words.push(month.slice(0, 3), month);
  }
  return words;
}

/**
 * Whether one token matches a word: a one character token must be the
 * whole word (`c` is a call, not every word with a C), a longer one its
 * start (`10` finds strike 1000, `jan` January, `2027` the year).
 */
function tokenMatches(token: string, words: readonly string[]): boolean {
  return token.length === 1 ? words.includes(token) : words.some((w) => w.startsWith(token));
}

/**
 * How well `i` matches `query`, lower is better, or null when it does not:
 * every token must match one of its words, in any order and any case.
 * 0: the symbol itself; 1: the symbol starts with the query; 2: every token
 * is the start of one of the symbol's parts; 3: the rest (a token needed a
 * derived field: an alias, the month, the day). An empty query matches
 * everything at 0.
 */
export function matchRank(i: Instrument, query: string): number | null {
  const tokens = searchTokens(query);
  if (tokens.length === 0) return 0;
  const words = instrumentWords(i);
  if (!tokens.every((t) => tokenMatches(t, words))) return null;
  const symbol = i.symbol.toUpperCase();
  const typed = tokens.join('-');
  if (symbol === typed) return 0;
  if (symbol.startsWith(typed)) return 1;
  const parts = symbol.split(/[\s-]+/);
  return tokens.every((t) => tokenMatches(t, parts)) ? 2 : 3;
}

/**
 * Every listed instrument, grouped by product, with one header per group;
 * with `query`, only the instruments every token of it matches
 * (`matchRank`), the best first: a group comes before another when its
 * best match is better, and inside a group the better matches come first
 * (listing order between equals), so Enter takes the best one.
 */
export function navigatorRows(instruments: readonly Instrument[], query = ''): NavRow[] {
  if (searchTokens(query).length > 0) return rankedRows(instruments, query);
  const rows: NavRow[] = [];
  let current: { label: string; start: number } | null = null;
  for (const i of instruments) {
    const label = product(i);
    if (!current || current.label !== label) {
      current = { label, start: rows.length };
      rows.push({ kind: 'header', label, count: 0 });
    }
    rows.push({ kind: 'instrument', instrument: i });
    const header = rows[current.start];
    if (header?.kind === 'header') rows[current.start] = { ...header, count: header.count + 1 };
  }
  return rows;
}

function rankedRows(instruments: readonly Instrument[], query: string): NavRow[] {
  const groups = new Map<
    string,
    { best: number; first: number; items: { i: Instrument; rank: number; at: number }[] }
  >();
  instruments.forEach((i, at) => {
    const rank = matchRank(i, query);
    if (rank === null) return;
    const label = product(i);
    const g = groups.get(label);
    if (g === undefined) groups.set(label, { best: rank, first: at, items: [{ i, rank, at }] });
    else {
      g.best = Math.min(g.best, rank);
      g.items.push({ i, rank, at });
    }
  });
  const rows: NavRow[] = [];
  const ordered = [...groups].sort(([, a], [, b]) => a.best - b.best || a.first - b.first);
  for (const [label, g] of ordered) {
    rows.push({ kind: 'header', label, count: g.items.length });
    g.items.sort((a, b) => a.rank - b.rank || a.at - b.at);
    for (const { i } of g.items) rows.push({ kind: 'instrument', instrument: i });
  }
  return rows;
}
