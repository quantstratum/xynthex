import { parseU32 } from '../units';
import type { InstrumentId } from '../wire/messages';

// The selected instrument and the screen survive a reload (ADR 0015
// decision 10) as the URL fragment `#s=<symbol>`, with `&v=chain` or
// `&v=portfolio` for the other screens: no storage, and a link names both.
// The route names the symbol, not the id: instrument ids are run-local, so
// after a run change the same id can be another contract (another strike),
// and a link must never open that one. An older link's `#i=<id>` is still
// read, as an id of the run the page sees first, and rewritten to its
// symbol once that run defines it.

export type Screen = 'trade' | 'chain' | 'portfolio';

const SCREENS: readonly Screen[] = ['trade', 'chain', 'portfolio'];

/** A symbol as a route may carry it: printable ASCII, no space, bounded. */
const SYMBOL = /^[\x21-\x7e]{1,64}$/;

export interface Route {
  /** The instrument's symbol (`#s=`). */
  readonly symbol: string | null;
  /** A run-local id from an older `#i=` link, while it names no symbol yet. */
  readonly id: InstrumentId | null;
  readonly screen: Screen;
}

function decode(s: string): string | null {
  try {
    const d = decodeURIComponent(s);
    return SYMBOL.test(d) ? d : null;
  } catch {
    // A malformed escape: no symbol.
    return null;
  }
}

/**
 * Each part of the fragment on its own: a bad screen does not cost a good
 * instrument, nor the reverse. A symbol wins over an id.
 */
export function readRoute(hash: string): Route {
  let id: InstrumentId | null = null;
  let symbol: string | null = null;
  let screen: Screen = 'trade';
  for (const part of hash.replace(/^#/, '').split('&')) {
    const s = /^s=(.+)$/.exec(part);
    if (s?.[1] !== undefined) symbol = decode(s[1]) ?? symbol;
    const i = /^i=([0-9]{1,10})$/.exec(part);
    if (i?.[1] !== undefined) id = parseU32(i[1]);
    const v = /^v=(.*)$/.exec(part);
    if (v !== null) screen = SCREENS.find((sc) => sc === v[1]) ?? screen;
  }
  return { symbol, id: symbol === null ? id : null, screen };
}

/** The fragment for a route: the symbol, or an unresolved old id kept as it came. */
export function writeRoute(route: Route): string {
  const parts = [
    route.symbol !== null
      ? `s=${encodeURIComponent(route.symbol)}`
      : route.id !== null
        ? `i=${String(route.id)}`
        : '',
    route.screen === 'trade' ? '' : `v=${route.screen}`,
  ];
  return `#${parts.filter((p) => p !== '').join('&')}`;
}

/**
 * Drop the route from the URL (a logout): the next session starts on the
 * default screen, not on an instrument the last one chose.
 */
export function clearRoute(
  h: Pick<History, 'replaceState'>,
  loc: Pick<Location, 'pathname' | 'search'>,
): void {
  h.replaceState(null, '', `${loc.pathname}${loc.search}`);
}
