import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type ReactNode,
  type RefObject,
} from 'react';
import { Icon } from './Icon';
import styles from './popover.module.css';

/**
 * A popover's keyboard behaviour: focus moves into it when it opens,
 * Escape or a click outside closes it, and focus returns to its button; in
 * a menu the arrow keys move between items, and Tab out closes it.
 */
export function usePopover(
  open: boolean,
  close: () => void,
  trigger: RefObject<HTMLElement | null>,
  panel: RefObject<HTMLElement | null>,
): void {
  useEffect(() => {
    if (!open) return;
    // The first Tab stop: a radio group's checked radio, not its first.
    const el0 = panel.current;
    if (el0 !== null) tabStops(el0)[0]?.focus();
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        close();
        trigger.current?.focus();
        return;
      }
      // A menu's items: the arrows, Home and End move between them.
      const el =
        panel.current?.getAttribute('role') === 'menu'
          ? panel.current
          : (panel.current?.querySelector('[role="menu"]') ?? null);
      if (el === null || !el.contains(document.activeElement)) return;
      const items = [...el.querySelectorAll<HTMLElement>('[role^="menuitem"]:not(:disabled)')];
      if (items.length === 0) return;
      const at = items.indexOf(document.activeElement as HTMLElement);
      const to =
        e.key === 'ArrowDown'
          ? (at + 1) % items.length
          : e.key === 'ArrowUp'
            ? (at - 1 + items.length) % items.length
            : e.key === 'Home'
              ? 0
              : e.key === 'End'
                ? items.length - 1
                : null;
      if (to === null) return;
      e.preventDefault();
      items.at(to)?.focus();
    };
    // Tab (or any focus move) out of the panel closes it.
    const onFocusOut = (e: FocusEvent) => {
      const next = e.relatedTarget as Node | null;
      if (next !== null && !panel.current?.contains(next) && !trigger.current?.contains(next)) {
        close();
      }
    };
    const el = panel.current;
    el?.addEventListener('focusout', onFocusOut);
    const onDown = (e: MouseEvent) => {
      const t = e.target as Node | null;
      if (t !== null && !panel.current?.contains(t) && !trigger.current?.contains(t)) close();
    };
    document.addEventListener('keydown', onKey);
    document.addEventListener('mousedown', onDown);
    return () => {
      document.removeEventListener('keydown', onKey);
      document.removeEventListener('mousedown', onDown);
      el?.removeEventListener('focusout', onFocusOut);
    };
  }, [open, close, trigger, panel]);
}

/**
 * A panel's Tab stops in order: its links and enabled controls, with a radio group
 * counted once (its checked radio, else its first), as the browser tabs.
 */
export function tabStops(el: HTMLElement): HTMLElement[] {
  const all = [
    ...el.querySelectorAll<HTMLElement>(
      'a[href], button:not(:disabled), input:not(:disabled), select:not(:disabled), textarea:not(:disabled), [tabindex]:not([tabindex="-1"])',
    ),
  ].filter(
    // Not a stop: a hidden input, or a control hidden itself or by an ancestor.
    (x) =>
      !(x instanceof HTMLInputElement && x.type === 'hidden') &&
      x.closest('[hidden]') === null &&
      getComputedStyle(x).display !== 'none',
  );
  const groups = new Map<string, HTMLInputElement>();
  for (const x of all) {
    if (!(x instanceof HTMLInputElement) || x.type !== 'radio' || x.name === '') continue;
    const had = groups.get(x.name);
    if (had === undefined || (!had.checked && x.checked)) groups.set(x.name, x);
  }
  return all.filter(
    (x) =>
      !(x instanceof HTMLInputElement) ||
      x.type !== 'radio' ||
      x.name === '' ||
      groups.get(x.name) === x,
  );
}

/** Whether `a` comes before `b` in the page. */
const isBefore = (a: Element, b: Element | null) =>
  b !== null && (a.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING) !== 0;

/**
 * A dialog's focus loop: Tab from its last stop goes to its first, and
 * Shift+Tab from its first to its last, so the focus stays inside.
 */
export function loopTab(e: ReactKeyboardEvent, panel: HTMLElement | null): void {
  if (e.key !== 'Tab' || panel === null) return;
  const stops = tabStops(panel);
  const first = stops[0];
  const last = stops.at(-1);
  if (first === undefined || last === undefined) return;
  const at = document.activeElement;
  if (!e.shiftKey && (at === last || !panel.contains(at))) {
    e.preventDefault();
    first.focus();
  } else if (e.shiftKey && (!panel.contains(at) || !isBefore(first, at))) {
    e.preventDefault();
    last.focus();
  }
}

/**
 * A toolbar dropdown (the chart type and the indicators): a button
 * with a chevron that opens a menu; Escape or an outside click closes it
 * and gives focus back to the button.
 */
export function Dropdown({
  label,
  title,
  children,
  align = 'left',
}: {
  /** The button's content (an icon, a value). */
  label: ReactNode;
  /** The button's accessible name. */
  title: string;
  /** The menu; `close` shuts it after a choice. */
  children: (close: () => void) => ReactNode;
  align?: 'left' | 'right';
}) {
  const [open, setOpen] = useState(false);
  const button = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const close = useCallback(() => {
    setOpen(false);
  }, []);
  usePopover(open, close, button, panel);
  // After a choice the menu closes and focus goes back to its button
  // (read in an effect: refs are not read during render).
  const wasOpen = useRef(false);
  useEffect(() => {
    const active = document.activeElement;
    if (wasOpen.current && !open && (active === null || active === document.body)) {
      button.current?.focus();
    }
    wasOpen.current = open;
  }, [open]);
  return (
    <span className={styles.wrap}>
      <button
        type="button"
        ref={button}
        className={styles.trigger}
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label={title}
        title={title}
        onClick={() => {
          setOpen((o) => !o);
        }}
      >
        {label}
        <Icon name="chevron-down" size={12} />
      </button>
      {open && (
        <div ref={panel} className={styles.menu} data-align={align} role="menu" aria-label={title}>
          {children(close)}
        </div>
      )}
    </span>
  );
}
