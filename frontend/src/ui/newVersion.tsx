import { useEffect, useState } from 'react';
import styles from './NewVersion.module.css';

/**
 * A tab left open keeps the bundle it loaded after a deploy until it is
 * reloaded. Every few minutes, and when the tab is shown again, the page
 * the server serves now (`index.html`, never cached) is read and its
 * entry script, whose name carries a content hash, compared with the one
 * this tab runs: another name is a new release, and a small notice offers
 * a Reload. The page is never reloaded by itself (an order may be half
 * typed). No server change: the name is the version.
 */

/** How often the served page is read while the tab is shown. */
export const VERSION_CHECK_MS = 5 * 60_000;

/** The entry script a page loads: the first module script's `src`, as written. */
export function entryScript(html: string): string | null {
  for (const m of html.matchAll(/<script\b([^>]*)>/gi)) {
    const attrs = m[1] ?? '';
    if (!/\btype\s*=\s*["']?module["']?/i.test(attrs)) continue;
    const src = /\bsrc\s*=\s*["']([^"']+)["']/i.exec(attrs)?.[1];
    if (src !== undefined && src !== '') return src;
  }
  return null;
}

export interface VersionEnv {
  /** The entry script this tab runs; `null` when it cannot be told. */
  readonly running: () => string | null;
  /** The page the server serves now; `null` when it could not be read. */
  readonly served: () => Promise<string | null>;
}

/** The browser's: this document's entry script, and `GET /` past every cache. */
export function browserVersionEnv(): VersionEnv {
  return {
    running: () =>
      document.querySelector('script[type="module"][src]')?.getAttribute('src') ?? null,
    served: async () => {
      const res = await fetch(import.meta.env.BASE_URL, {
        cache: 'no-store',
        credentials: 'same-origin',
        headers: { Accept: 'text/html' },
      });
      return res.ok ? res.text() : null;
    },
  };
}

/**
 * The entry script of the release the server serves when it is not the
 * one this tab runs; `null` when it is the same or either is unknown (a
 * failed read, a page without one: no notice on a doubt).
 */
export async function newVersion(env: VersionEnv): Promise<string | null> {
  const running = env.running();
  if (running === null) return null;
  let html: string | null;
  try {
    html = await env.served();
  } catch {
    return null;
  }
  const served = html === null ? null : entryScript(html);
  return served !== null && served !== running ? served : null;
}

/**
 * The entry script of a newer release once one is found, else `null`:
 * checked every `everyMs` while the tab is shown and each time it is shown
 * again, one check at a time.
 */
export function useNewVersion(env: VersionEnv, everyMs: number = VERSION_CHECK_MS): string | null {
  const [found, setFound] = useState<string | null>(null);
  useEffect(() => {
    let busy = false;
    let live = true;
    const check = () => {
      if (busy || document.visibilityState === 'hidden') return;
      busy = true;
      void newVersion(env)
        .then((v) => {
          if (live && v !== null) setFound(v);
        })
        .finally(() => {
          busy = false;
        });
    };
    const timer = setInterval(check, everyMs);
    const onVisible = () => {
      if (document.visibilityState === 'visible') check();
    };
    document.addEventListener('visibilitychange', onVisible);
    return () => {
      live = false;
      clearInterval(timer);
      document.removeEventListener('visibilitychange', onVisible);
    };
  }, [env, everyMs]);
  return found;
}

/** One for the page, so the check's effect is not made again on each render. */
const BROWSER_ENV = browserVersionEnv();

export interface NewVersionNoticeProps {
  readonly env?: VersionEnv;
  readonly everyMs?: number;
  readonly onReload?: () => void;
}

/**
 * "A new version is available" with Reload and Dismiss, in a corner of the
 * page. Dismissed, it comes back only for a later release.
 */
export function NewVersionNotice({ env = BROWSER_ENV, everyMs, onReload }: NewVersionNoticeProps) {
  const found = useNewVersion(env, everyMs);
  const [dismissed, setDismissed] = useState<string | null>(null);
  if (found === null || found === dismissed) return null;
  const reload =
    onReload ??
    (() => {
      window.location.reload();
    });
  return (
    <div className={styles.notice} role="status">
      <span className={styles.text}>A new version is available</span>
      <button type="button" className={styles.reload} onClick={reload}>
        Reload
      </button>
      <button
        type="button"
        className={styles.dismiss}
        onClick={() => {
          setDismissed(found);
        }}
      >
        Dismiss
      </button>
    </div>
  );
}
