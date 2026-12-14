// The order book's bar mode, kept in `localStorage` under a versioned key
// (a display preference, as the chain's columns): it lasts across views
// and reloads. A stored value that does not parse is the default.

/** What a ladder bar measures: the level's own size, or the running total to it. */
export type BarMode = 'level' | 'cumulative';

/** The key, versioned: a later shape gets a new key, not a misread. */
export const BOOK_PREFS_KEY = 'xynthex.book.v1';

export interface BookPrefs {
  readonly bars: BarMode;
}

export const DEFAULT_BOOK_PREFS: BookPrefs = { bars: 'level' };

/** The stored choice, or the default when it is missing, unknown or unreadable. */
export function readBookPrefs(storage: Pick<Storage, 'getItem'> | null): BookPrefs {
  try {
    const raw = storage?.getItem(BOOK_PREFS_KEY) ?? null;
    if (raw === null) return DEFAULT_BOOK_PREFS;
    const v: unknown = JSON.parse(raw);
    if (typeof v !== 'object' || v === null) return DEFAULT_BOOK_PREFS;
    const { bars } = v as { bars?: unknown };
    return { bars: bars === 'cumulative' || bars === 'level' ? bars : DEFAULT_BOOK_PREFS.bars };
  } catch {
    return DEFAULT_BOOK_PREFS;
  }
}

/** Keep the choice; a storage that refuses leaves it for this page only. */
export function writeBookPrefs(storage: Pick<Storage, 'setItem'> | null, p: BookPrefs): void {
  try {
    storage?.setItem(BOOK_PREFS_KEY, JSON.stringify({ bars: p.bars }));
  } catch {
    // Not kept.
  }
}
