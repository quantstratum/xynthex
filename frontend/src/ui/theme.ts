import { useSyncExternalStore } from 'react';

// The colour theme (XM8-02): `data-theme` on the root element, kept in
// `localStorage` (a display preference only, never the token).

export type Theme = 'dark' | 'light' | 'cvd';

export const THEMES: readonly { readonly id: Theme; readonly label: string }[] = [
  { id: 'dark', label: 'Dark' },
  { id: 'light', label: 'Light' },
  { id: 'cvd', label: 'Dark, colour blind safe' },
];

const KEY = 'xynthex.theme';

export function isTheme(v: unknown): v is Theme {
  return v === 'dark' || v === 'light' || v === 'cvd';
}

/** The stored theme, or dark. */
export function readTheme(storage: Pick<Storage, 'getItem'> | null): Theme {
  try {
    const v = storage?.getItem(KEY) ?? null;
    return isTheme(v) ? v : 'dark';
  } catch {
    return 'dark';
  }
}

/** Apply a theme to `root` and keep it in `storage` when there is one. */
export function applyTheme(
  theme: Theme,
  root: HTMLElement,
  storage: Pick<Storage, 'setItem'> | null,
): void {
  root.dataset['theme'] = theme;
  try {
    storage?.setItem(KEY, theme);
  } catch {
    // Not kept, then: the theme still applies to this page.
  }
}

/** `localStorage`, or `null` where it is not reachable. */
export function themeStorage(): Storage | null {
  try {
    return typeof localStorage === 'undefined' ? null : localStorage;
  } catch {
    return null;
  }
}

/** The root's `data-theme`, re-read when it changes (charts read their colours by it). */
export function useThemeName(): string {
  return useSyncExternalStore(
    (l) => {
      const o = new MutationObserver(l);
      o.observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme'] });
      return () => {
        o.disconnect();
      };
    },
    () => document.documentElement.dataset['theme'] ?? 'dark',
  );
}

/**
 * Follow a theme chosen in another tab: the `storage` event fires in every
 * other tab of this origin. Applied to `root` only (the value is already
 * stored). Returns the unsubscribe.
 */
export function followThemeAcrossTabs(
  target: Pick<Window, 'addEventListener' | 'removeEventListener'>,
  root: HTMLElement,
): () => void {
  const on = (e: StorageEvent) => {
    if (e.key === KEY && isTheme(e.newValue)) root.dataset['theme'] = e.newValue;
  };
  target.addEventListener('storage', on);
  return () => {
    target.removeEventListener('storage', on);
  };
}

/**
 * Print in the light palette whatever the theme: `data-theme` turns light
 * on `beforeprint` and back on `afterprint`, so the CSS tokens and the
 * canvas charts (which redraw on a theme change) print dark on white with
 * the browser's background graphics off. Also when the print media query
 * starts or stops matching (`print`, given as `media`): a print that fires
 * no `beforeprint` (a headless PDF, print emulation) gets the light palette
 * too. Not stored: the choice is kept. Returns the unsubscribe.
 */
export function installPrintTheme(
  target: Pick<Window, 'addEventListener' | 'removeEventListener'>,
  root: HTMLElement,
  media?: Pick<MediaQueryList, 'matches' | 'addEventListener' | 'removeEventListener'>,
): () => void {
  let saved: string | undefined | null = null;
  // One recheck after a deferred `afterprint` (an animation frame runs only
  // once the page is back on screen): should the media query not report
  // its end, the palette still comes back.
  let recheck = 0;
  const cancelRecheck = () => {
    if (recheck !== 0 && typeof cancelAnimationFrame === 'function') cancelAnimationFrame(recheck);
    recheck = 0;
  };
  const before = () => {
    cancelRecheck();
    if (saved !== null) return;
    saved = root.dataset['theme'];
    root.dataset['theme'] = 'light';
  };
  const after = () => {
    // Still printing (a headless PDF fires `afterprint` while print
    // emulation goes on): the media's own change restores it, or the
    // recheck.
    if (saved === null) return;
    if (media?.matches === true) {
      if (recheck === 0 && typeof requestAnimationFrame === 'function') {
        recheck = requestAnimationFrame(() => {
          recheck = 0;
          if (!media.matches) after();
        });
      }
      return;
    }
    cancelRecheck();
    // Restore only what `before` changed: a theme chosen meanwhile (in
    // another tab, during the print dialog) stays.
    if (root.dataset['theme'] === 'light') {
      if (saved === undefined) delete root.dataset['theme'];
      else root.dataset['theme'] = saved;
    }
    saved = null;
  };
  const change = () => {
    if (media?.matches === true) before();
    else after();
  };
  target.addEventListener('beforeprint', before);
  target.addEventListener('afterprint', after);
  media?.addEventListener('change', change);
  if (media?.matches === true) before();
  return () => {
    cancelRecheck();
    target.removeEventListener('beforeprint', before);
    target.removeEventListener('afterprint', after);
    media?.removeEventListener('change', change);
  };
}
