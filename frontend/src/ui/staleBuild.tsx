import { Component, type ReactNode } from 'react';
import styles from './StaleBuild.module.css';
import ui from './ui.module.css';

/**
 * QA 89: a tab opened before a deploy asks for chunks the new release no
 * longer serves (their names carry a content hash), so a lazy import
 * fails. The first failure reloads the page once, which loads the new
 * index and its chunks; a failure again within a minute is not retried
 * (no reload loop) and reaches {@link StaleBuildBoundary}.
 *
 * Only while nothing can be lost: the login. On the trading screen a
 * reload clears the ticket and closes the order session, so there the page
 * says it and waits for the user ({@link StalePart}).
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
 * the last minute; otherwise its error.
 */
export function importOrReload<T>(load: () => Promise<T>, env: ReloadEnv): Promise<T> {
  return load().catch((e: unknown) => {
    const now = env.now();
    const last = lastReload(env);
    if (env.storage !== null && (last === null || now - last > CHUNK_RELOAD_WINDOW_MS)) {
      try {
        env.storage.setItem(CHUNK_RELOAD_KEY, String(now));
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

/** A chunk of the trading screen that did not load. */
export class ChunkError extends Error {}

/** `load()`, its failure told from any other by {@link StalePart}. */
export function importPart<T>(load: () => Promise<T>): Promise<T> {
  return load().catch((e: unknown) => {
    throw new ChunkError('a part of the app did not load', { cause: e });
  });
}

/** Reload the page, and show `view` again after it ({@link takeReloadView}). */
export function reloadFor(view: string | undefined, env: ReloadEnv): void {
  try {
    if (view !== undefined) {
      env.storage?.setItem(CHUNK_RELOAD_KEY, String(env.now()));
      env.storage?.setItem(CHUNK_VIEW_KEY, view);
    }
  } catch {
    // Storage refused: the page opens on its default view.
  }
  env.reload();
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

interface PartProps {
  readonly children: ReactNode;
  /** What did not load, as the sentence starts: "The depth chart". */
  readonly what: string;
  /** The view to come back to after the reload. */
  readonly view?: string;
  /** Shown instead of the sentence and the button, where they do not fit. */
  readonly brief?: string;
  readonly env?: ReloadEnv;
}

interface PartState {
  readonly error: Error | null;
}

/**
 * A part of the trading screen whose chunk is gone: its place says so, with
 * a Reload button and what a reload costs, and the rest goes on working.
 */
export class StalePart extends Component<PartProps, PartState> {
  override state: PartState = { error: null };

  static getDerivedStateFromError(error: Error): PartState {
    return { error };
  }

  override render(): ReactNode {
    const { error } = this.state;
    if (error === null) return this.props.children;
    // A fault of the part itself is not a deploy: the page's boundary has it.
    if (!(error instanceof ChunkError)) throw error;
    const { what, view, brief, env = browserReloadEnv() } = this.props;
    if (brief !== undefined) return <p className={`${styles.text} ${styles.brief}`}>{brief}</p>;
    return (
      <div className={`${styles.stale} ${styles.part}`} role="alert">
        <p className={styles.text}>
          {what} did not load: Xynthex was probably updated. Reload to get the new version. A reload
          clears the ticket and closes your order session.
        </p>
        <button
          type="button"
          className={`${ui.button} ${ui.small}`}
          onClick={() => {
            reloadFor(view, env);
          }}
        >
          Reload
        </button>
      </div>
    );
  }
}
