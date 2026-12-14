// Tabs as the ARIA pattern has them: a `tablist` holds only `tab`s, each
// names the `tabpanel` it shows (`aria-controls`), only the selected tab
// is in the tab order, and the arrow keys (with Home and End) move between
// tabs and select the one they land on.

import { useEffect, useState, type KeyboardEvent, type RefObject } from 'react';

/** The tablist's key handler: Left / Right wrap, Home and End go to the ends. */
export function onTabKeys(e: KeyboardEvent<HTMLElement>): void {
  const tabs = [...e.currentTarget.querySelectorAll<HTMLElement>('[role="tab"]:not([disabled])')];
  const at = tabs.findIndex((t) => t === document.activeElement);
  if (at === -1 || tabs.length === 0) return;
  const to =
    e.key === 'ArrowRight'
      ? (at + 1) % tabs.length
      : e.key === 'ArrowLeft'
        ? (at - 1 + tabs.length) % tabs.length
        : e.key === 'Home'
          ? 0
          : e.key === 'End'
            ? tabs.length - 1
            : null;
  if (to === null) return;
  e.preventDefault();
  const next = tabs[to];
  next?.focus();
  next?.click();
}

/** The props of one tab: selected state, roving tab index and the panel it controls. */
export const tabProps = (selected: boolean, panel: string) => ({
  role: 'tab' as const,
  'aria-selected': selected,
  'aria-controls': panel,
  tabIndex: selected ? 0 : -1,
});

/**
 * A tab row that scrolls sideways (the account panel's at 1024 px and
 * under, QA 41): which edges have tabs past them, for the fade, and the
 * names of the tabs not wholly in view, for the "+N" hint.
 */
export interface TabOverflow {
  /** `left`, `right`, `both` or `none`: the edges with tabs past them. */
  readonly fade: 'none' | 'left' | 'right' | 'both';
  /** The tabs cut or out of view, in order, by their names. */
  readonly hidden: readonly string[];
  /** The first of them past the right edge, by name (none: they are all past the left). */
  readonly next: string | null;
}

export const NO_OVERFLOW: TabOverflow = { fade: 'none', hidden: [], next: null };

/** A tab's name: its label without its count (the first text in it). */
export function tabName(tab: Element): string {
  const first = tab.firstChild;
  return (first?.nodeType === 3 ? first.textContent : tab.textContent)?.trim() ?? '';
}

/** Measure a tab row: what is past its edges now. */
export function tabOverflow(list: HTMLElement): TabOverflow {
  const box = list.getBoundingClientRect();
  const hidden: string[] = [];
  let next: string | null = null;
  for (const t of list.querySelectorAll('[role="tab"]')) {
    const r = t.getBoundingClientRect();
    const pastRight = r.right > box.right + 0.5;
    if (r.left < box.left - 0.5 || pastRight) {
      hidden.push(tabName(t));
      if (pastRight && next === null) next = tabName(t);
    }
  }
  const left = list.scrollLeft > 0.5;
  const right = list.scrollLeft + list.clientWidth < list.scrollWidth - 0.5;
  const fade = left && right ? 'both' : left ? 'left' : right ? 'right' : 'none';
  return { fade, hidden, next };
}

const same = (a: TabOverflow, b: TabOverflow) =>
  a.fade === b.fade && a.next === b.next && a.hidden.join('\n') === b.hidden.join('\n');

/** `tabOverflow` of the row, kept as it scrolls and resizes. */
export function useTabOverflow(ref: RefObject<HTMLElement | null>): TabOverflow {
  const [state, setState] = useState<TabOverflow>(NO_OVERFLOW);
  useEffect(() => {
    const list = ref.current;
    if (list === null || typeof ResizeObserver === 'undefined') return;
    const measure = () => {
      const now = tabOverflow(list);
      setState((s) => (same(s, now) ? s : now));
    };
    // The observer reports the row once as it starts, then on every resize.
    const ro = new ResizeObserver(measure);
    ro.observe(list);
    for (const t of list.children) ro.observe(t);
    list.addEventListener('scroll', measure, { passive: true });
    return () => {
      ro.disconnect();
      list.removeEventListener('scroll', measure);
    };
  }, [ref]);
  return state;
}
