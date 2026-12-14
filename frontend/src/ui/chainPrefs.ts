// The Chain screen's column toggles and strike window, kept in
// `localStorage` under a versioned key (a display preference, as the theme):
// they last across views and reloads. A stored value that does not parse or
// names an unknown column falls back to the defaults.

export type ChainColumn = 'delta' | 'gamma' | 'theta' | 'vega' | 'iv' | 'oi' | 'position';

export const CHAIN_COLUMNS: readonly ChainColumn[] = [
  'delta',
  'gamma',
  'theta',
  'vega',
  'iv',
  'oi',
  'position',
];

/** The key, versioned: a later shape gets a new key, not a misread. */
export const CHAIN_PREFS_KEY = 'xynthex.chain.v1';

/** The strike windows, by a stable id (not their place in the list). */
export type ChainWindow = 'atm6' | 'atm10' | 'all';

export const CHAIN_WINDOWS: readonly ChainWindow[] = ['atm6', 'atm10', 'all'];

export interface ChainPrefs {
  readonly columns: readonly ChainColumn[];
  readonly window: ChainWindow;
}

export const DEFAULT_CHAIN_PREFS: ChainPrefs = { columns: CHAIN_COLUMNS, window: 'atm6' };

const isColumn = (v: unknown): v is ChainColumn =>
  typeof v === 'string' && (CHAIN_COLUMNS as readonly string[]).includes(v);
const isWindow = (v: unknown): v is ChainWindow =>
  typeof v === 'string' && (CHAIN_WINDOWS as readonly string[]).includes(v);

/**
 * The stored choices, each field checked on its own: unknown column names
 * (from a newer build) are dropped, an unknown window is the default one,
 * and a value that does not parse is the defaults.
 */
export function readChainPrefs(storage: Pick<Storage, 'getItem'> | null): ChainPrefs {
  try {
    const raw = storage?.getItem(CHAIN_PREFS_KEY) ?? null;
    if (raw === null) return DEFAULT_CHAIN_PREFS;
    const v: unknown = JSON.parse(raw);
    if (typeof v !== 'object' || v === null || Array.isArray(v)) return DEFAULT_CHAIN_PREFS;
    const { columns, window } = v as { columns?: unknown; window?: unknown };
    return {
      // In the screen's order, once each.
      columns: Array.isArray(columns)
        ? CHAIN_COLUMNS.filter((c) => columns.some((x) => x === c && isColumn(x)))
        : DEFAULT_CHAIN_PREFS.columns,
      window: isWindow(window) ? window : DEFAULT_CHAIN_PREFS.window,
    };
  } catch {
    return DEFAULT_CHAIN_PREFS;
  }
}

/** Keep the choices; a storage that refuses leaves them for this page only. */
export function writeChainPrefs(storage: Pick<Storage, 'setItem'> | null, p: ChainPrefs): void {
  try {
    storage?.setItem(CHAIN_PREFS_KEY, JSON.stringify({ columns: p.columns, window: p.window }));
  } catch {
    // Not kept.
  }
}
