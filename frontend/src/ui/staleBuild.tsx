import { Component, type ReactNode } from 'react';
import styles from './StaleBuild.module.css';
import ui from './ui.module.css';

/**
 * QA 89: a tab opened before a deploy asks for chunks the new release no
 * longer serves (their names carry a content hash), so a lazy import
 * fails. The first failure reloads the page once, which loads the new
 * index and its chunks; a failure again within a minute is not retried
 * (no reload loop) and reaches {@link StaleBuildBoundary}.
 */
export const CHUNK_RELOAD_KEY = 'xynthex.chunkReload';

/** How long one reload covers: a second failure within it is shown. */
export const CHUNK_RELOAD_WINDOW_MS = 60_000;

/**
 * QA 30a: the view whose lazy chunk caused the reload (the order book's
 * Depth tab), so the reloaded page shows it again instead of its default.
 * Read once by {@link takeReloadView}; no other UI state is kept.
 */
export const CHUNK_VIEW_KEY = 'xynthex.chunkView';

export interface ReloadEnv {
  /** This tab's sessionStorage; `null` when unavailable (then no reload). */
  readonly storage: Pick<Storage, 'getItem' | 'setItem' | 'removeItem'> | null;
  readonly reload: () => void;
  readonly now: () => number;
}

/** The browser's: this tab's sessionStorage, `location.reload`, the wall clock. */
function sessionStore(): Storage | null {
  try {
    return window.sessionStorage;
  } catch {
    return null;
  }
}

export function browserReloadEnv(): ReloadEnv {
  return {
    storage: sessionStore(),
    reload: () => {
      window.location.reload();
    },
    now: () => Date.now(),
  };
}

function lastReload(env: ReloadEnv): number | null {
  try {
    const v = env.storage?.getItem(CHUNK_RELOAD_KEY) ?? null;
    if (v === null) return null;
    const t: unknown = JSON.parse(v);
    return typeof t === 'number' && Number.isFinite(t) ? t : null;
  } catch {
    return null;
  }
}

/**
 * `load()`, or one reload of the page when it fails and none was made in
 * the last minute; otherwise its error. `view` names what asked for the
 * chunk when that is a choice the user made (a tab): the reloaded page
 * restores it with {@link takeReloadView}.
 */
export function importOrReload<T>(
  load: () => Promise<T>,
  env: ReloadEnv,
  view?: string,
): Promise<T> {
  return load().catch((e: unknown) => {
    const now = env.now();
    const last = lastReload(env);
    if (env.storage !== null && (last === null || now - last > CHUNK_RELOAD_WINDOW_MS)) {
      try {
        env.storage.setItem(CHUNK_RELOAD_KEY, String(now));
        if (view !== undefined) env.storage.setItem(CHUNK_VIEW_KEY, view);
        env.reload();
        // The page is going away: nothing renders meanwhile.
        return new Promise<T>(() => undefined);
      } catch {
        // Storage refused: no reload, the error is shown.
      }
    }
    throw e;
  });
}

/**
 * Whether the page was just reloaded for `view`'s chunk (QA 30a): true
 * once, within the reload's minute; the mark is cleared when read, so a
 * later mount shows its default again.
 */
export function takeReloadView(view: string, env: ReloadEnv): boolean {
  try {
    if (env.storage?.getItem(CHUNK_VIEW_KEY) !== view) return false;
    env.storage.removeItem(CHUNK_VIEW_KEY);
    const last = lastReload(env);
    return last !== null && env.now() - last <= CHUNK_RELOAD_WINDOW_MS;
  } catch {
    return false;
  }
}

interface BoundaryProps {
  readonly children: ReactNode;
  readonly onReload?: () => void;
}

interface BoundaryState {
  readonly failed: boolean;
}

/** A failed lazy load shown with a Reload button, never a blank page. */
export class StaleBuildBoundary extends Component<BoundaryProps, BoundaryState> {
  override state: BoundaryState = { failed: false };

  static getDerivedStateFromError(): BoundaryState {
    return { failed: true };
  }

  override render(): ReactNode {
    if (!this.state.failed) return this.props.children;
    const reload =
      this.props.onReload ??
      (() => {
        window.location.reload();
      });
    return (
      <div className={styles.stale} role="alert">
        <p className={styles.title}>Xynthex was updated</p>
        <p className={styles.text}>
          This page could not load part of the app. Reload to get the new version.
        </p>
        <button type="button" className={ui.button} onClick={reload}>
          Reload
        </button>
      </div>
    );
  }
}
