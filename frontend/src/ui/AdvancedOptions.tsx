// The ticket's advanced options in the short layout (QA 37): closed, one
// 24 px line that sums them up ("GTC · COD on") with More; open, the
// options themselves and Less. Open or closed is a display preference,
// kept in `localStorage` and shared by the order ticket and the Stop tab.

import { useId, useSyncExternalStore, type ReactNode } from 'react';
import { themeStorage } from './theme';
import styles from './Trading.module.css';
import ui from './ui.module.css';

/** The key, versioned: a later shape gets a new key, not a misread. */
export const TICKET_PREFS_KEY = 'xynthex.ticket.v1';

/** Whether the advanced options are open: the stored choice, closed when missing or unreadable. */
export function readAdvancedOpen(storage: Pick<Storage, 'getItem'> | null): boolean {
  try {
    const raw = storage?.getItem(TICKET_PREFS_KEY) ?? null;
    if (raw === null) return false;
    const v: unknown = JSON.parse(raw);
    return typeof v === 'object' && v !== null && (v as { advanced?: unknown }).advanced === true;
  } catch {
    return false;
  }
}

/** Keep the choice; a storage that refuses leaves it for this page only. */
export function writeAdvancedOpen(storage: Pick<Storage, 'setItem'> | null, open: boolean): void {
  try {
    storage?.setItem(TICKET_PREFS_KEY, JSON.stringify({ advanced: open }));
  } catch {
    // Not kept.
  }
}

// One state for every ticket on the page: the Stop tab follows the order
// ticket's choice and the other way round.
let current: boolean | null = null;
const listeners = new Set<() => void>();
const snapshot = (): boolean => (current ??= readAdvancedOpen(themeStorage()));
const subscribe = (l: () => void) => {
  listeners.add(l);
  return () => {
    listeners.delete(l);
  };
};

/** Open or close the advanced options everywhere, and keep the choice. */
export function setAdvancedOpen(open: boolean): void {
  current = open;
  writeAdvancedOpen(themeStorage(), open);
  for (const l of listeners) l();
}

/** Forget the page's state (tests): the next read is the stored choice. */
export function resetAdvancedOpen(): void {
  current = null;
}

export function AdvancedOptions({ summary, children }: { summary: string; children: ReactNode }) {
  const open = useSyncExternalStore(subscribe, snapshot);
  const id = useId();
  return (
    <div className={styles.advanced}>
      <div className={styles.advancedLine}>
        <span className={`${ui.caption} ${ui.secondary} ${styles.advancedSummary}`}>{summary}</span>
        <button
          type="button"
          className={styles.advancedToggle}
          aria-expanded={open}
          aria-controls={open ? id : undefined}
          aria-label={open ? 'Less options' : `More options: ${summary}`}
          onClick={() => {
            setAdvancedOpen(!open);
          }}
        >
          {open ? 'Less' : 'More'} <span aria-hidden="true">{open ? '▴' : '▾'}</span>
        </button>
      </div>
      {open && (
        <div id={id} className={styles.advancedBody}>
          {children}
        </div>
      )}
    </div>
  );
}
