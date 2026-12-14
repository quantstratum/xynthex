// Tabs as the ARIA pattern has them: a `tablist` holds only `tab`s, each
// names the `tabpanel` it shows (`aria-controls`), only the selected tab
// is in the tab order, and the arrow keys (with Home and End) move between
// tabs and select the one they land on.

import type { KeyboardEvent } from 'react';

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
