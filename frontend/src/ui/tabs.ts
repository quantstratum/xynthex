// Tabs as the ARIA pattern has them: a `tablist` holds only `tab`s, each
// names the `tabpanel` it shows (`aria-controls`), only the selected tab
// is in the tab order, and the arrow keys (with Home and End) move between
// tabs and select the one they land on.

import { useLayoutEffect, useState, type KeyboardEvent, type RefObject } from 'react';

/**
 * The tablist's key handler: Left / Right wrap, Home and End go to the
 * ends; a tab left out of the row (`data-cut`, in its "+N" menu) is skipped.
 */
export function onTabKeys(e: KeyboardEvent<HTMLElement>): void {
  const tabs = [
    ...e.currentTarget.querySelectorAll<HTMLElement>(
      '[role="tab"]:not([disabled]):not([data-cut])',
    ),
  ];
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

/**
 * The props of one tab: selected state, roving tab index and the panel it
 * controls; `null` while that panel is not in the page (QA N47: a
 * collapsed one), so `aria-controls` never names a missing id.
 */
export const tabProps = (selected: boolean, panel: string | null) => ({
  role: 'tab' as const,
  'aria-selected': selected,
  ...(panel === null ? {} : { 'aria-controls': panel }),
  tabIndex: selected ? 0 : -1,
});

/**
 * A tab row that shows whole tabs only (QA 61): the account panel's at
 * 1024 px and under had a sliver of the next tab ("Order history 1 A")
 * before its "+N". The tabs that do not fit leave the row (they stay in
 * the DOM, laid out off the row so their width is still measured) and
 * the "+N" menu lists them.
 */
export interface TabRoom {
  /** The width the tabs and the "+N" button share. */
  readonly room: number;
  /** Each tab's own width, in order. */
  readonly widths: readonly number[];
}

/** The room kept for the "+N" button (and its gap) when a tab is left out. */
export const MORE_TABS_WIDTH = 44;

/**
 * Which tabs are shown whole in `room`: every one when all fit; else the
 * leading ones that fit beside the "+N" button (`more` px), and the
 * selected one always, in its place among them.
 */
export function fitTabs(
  widths: readonly number[],
  room: number,
  selected: number,
  more: number = MORE_TABS_WIDTH,
): boolean[] {
  const total = widths.reduce((a, w) => a + w, 0);
  if (total <= room + 0.5) return widths.map(() => true);
  const shown = widths.map((_, k) => k === selected);
  let used = widths[selected] ?? 0;
  for (const [k, w] of widths.entries()) {
    if (k === selected) continue;
    // The leading tabs only: one that does not fit ends the row.
    if (used + w > room - more + 0.5) break;
    used += w;
    shown[k] = true;
  }
  return shown;
}

/** The row's room and its tabs' widths, kept as they resize (`null` before the first measure). */
export function useTabRoom(
  box: RefObject<HTMLElement | null>,
  list: RefObject<HTMLElement | null>,
): TabRoom | null {
  const [state, setState] = useState<TabRoom | null>(null);
  useLayoutEffect(() => {
    const b = box.current;
    const l = list.current;
    if (b === null || l === null || typeof ResizeObserver === 'undefined') return;
    const measure = () => {
      const now: TabRoom = {
        room: b.clientWidth,
        widths: [...l.querySelectorAll('[role="tab"]')].map((t) => t.getBoundingClientRect().width),
      };
      setState((s) =>
        s !== null && s.room === now.room && s.widths.join() === now.widths.join() ? s : now,
      );
    };
    // The observer reports each box once as it starts, then on every resize
    // (a tab's count growing a digit too, shown or not).
    const ro = new ResizeObserver(measure);
    ro.observe(b);
    for (const t of l.children) ro.observe(t);
    return () => {
      ro.disconnect();
    };
  }, [box, list]);
  return state;
}
