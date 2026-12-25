import { useEffect, useState } from 'react';
import styles from './NewVersion.module.css';
import ui from './ui.module.css';

/**
 * A tab left open keeps the bundle it loaded after a deploy until it is
 * reloaded. Every few minutes, and when the tab is shown again, the page
 * the server serves now (`index.html`, never cached) is read and its
 * entry script and entry stylesheet, whose names carry a content hash,
 * compared with the ones this tab runs: another name of either is a new
 * release (a deploy that changes only the CSS changes only the
 * stylesheet's name), and a small notice offers a Reload. The page is
 * never reloaded by itself (an order may be half typed). No server
 * change: the names are the version.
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

/** An entry stylesheet's name: `index-<hash>.css`, in any directory. */
const ENTRY_STYLE = /(?:^|\/)index-[^/?#]*\.css(?:[?#].*)?$/i;

/** Whether a stylesheet's `href`, as written, is the entry stylesheet's. */
export function isEntryStylesheet(href: string): boolean {
  return ENTRY_STYLE.test(href);
}

/** The entry stylesheet a page loads: the first `index-*.css` stylesheet's `href`, as written. */
export function entryStylesheet(html: string): string | null {
  for (const m of html.matchAll(/<link\b([^>]*)>/gi)) {
    const attrs = m[1] ?? '';
    if (!/\brel\s*=\s*["']?stylesheet["']?/i.test(attrs)) continue;
    const href = /\bhref\s*=\s*["']([^"']+)["']/i.exec(attrs)?.[1];
    if (href !== undefined && isEntryStylesheet(href)) return href;
  }
  return null;
}

/** A release, as a page names it: its entry script and its entry stylesheet. */
export interface Release {
  readonly script: string;
  /** `null` for a page without one (the dev server's). */
  readonly style: string | null;
}

/** The release a page loads; `null` for a page without an entry script. */
export function releaseOf(html: string): Release | null {
  const script = entryScript(html);
  return script === null ? null : { script, style: entryStylesheet(html) };
}

/** One string per release, so that a dismissed one is known again. */
export function releaseKey(r: Release): string {
  return r.style === null ? r.script : `${r.script} ${r.style}`;
}

export interface VersionEnv {
  /** The release this tab runs; `null` when it cannot be told. */
  readonly running: () => Release | null;
  /** The page the server serves now; `null` when it could not be read. */
  readonly served: () => Promise<string | null>;
}

/** The browser's: this document's entry script and stylesheet, and `GET /` past every cache. */
export function browserVersionEnv(): VersionEnv {
  return {
    running: () => {
      const script =
        document.querySelector('script[type="module"][src]')?.getAttribute('src') ?? null;
      if (script === null) return null;
      let style: string | null = null;
      for (const link of document.querySelectorAll('link[rel="stylesheet"][href]')) {
        const href = link.getAttribute('href');
        if (href !== null && isEntryStylesheet(href)) {
          style = href;
          break;
        }
      }
      return { script, style };
    },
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
 * The key (`releaseKey`) of the release the server serves when it is
 * not the one this tab runs: another entry script, or another entry
 * stylesheet when both pages name one. `null` when it is the same or
 * either is unknown (a failed read, a page without an entry script: no
 * notice on a doubt).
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
  const served = html === null ? null : releaseOf(html);
  if (served === null) return null;
  const styleChanged =
    served.style !== null && running.style !== null && served.style !== running.style;
  return served.script !== running.script || styleChanged ? releaseKey(served) : null;
}

/**
 * The key of a newer release once one is found, else `null`:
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
      <button type="button" className={`${ui.button} ${ui.small}`} onClick={reload}>
        Reload
      </button>
      <button
        type="button"
        className={`${ui.button} ${ui.ghostButton} ${ui.small}`}
        onClick={() => {
          setDismissed(found);
        }}
      >
        Dismiss
      </button>
    </div>
  );
}
