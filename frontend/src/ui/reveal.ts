// A focused table cell is scrolled into its scroll box, and out from under
// the box's sticky columns (the action column at the right edge, the
// chain's strike). The browser scrolls a focused control into view, but
// not out from under a sticky cell, and not when only an outer box clips.

/** The nearest ancestor that scrolls sideways, or `null`. */
function scroller(el: HTMLElement): HTMLElement | null {
  for (let p = el.parentElement; p !== null; p = p.parentElement) {
    const x = getComputedStyle(p).overflowX;
    if ((x === 'auto' || x === 'scroll') && p.scrollWidth > p.clientWidth) return p;
  }
  return null;
}

/**
 * Bring a focused element in a table cell into view: nearest, so nothing
 * moves when it is already in view; then clear of any sticky cell of its
 * row that covers it.
 */
export function revealFocused(target: EventTarget | null): void {
  if (!(target instanceof HTMLElement)) return;
  const cell = target.closest('td, th');
  if (cell === null || cell.closest('table') === null) return;
  if (clipped(target)) target.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  if (cell.hasAttribute('data-sticky')) return;
  const box = scroller(cell as HTMLElement);
  const row = cell.parentElement;
  if (box === null || row === null) return;
  const at = target.getBoundingClientRect();
  const mid = box.getBoundingClientRect().left + box.clientWidth / 2;
  for (const s of row.querySelectorAll<HTMLElement>(':scope > [data-sticky]')) {
    const r = s.getBoundingClientRect();
    if (r.right <= at.left || r.left >= at.right) continue;
    // A sticky cell on the right covers the target's right end: scroll on.
    if (r.left + r.width / 2 >= mid) box.scrollLeft += at.right - r.left;
    else box.scrollLeft -= r.right - at.left;
  }
}

/** Whether the focus came from the keyboard (`:focus-visible`). */
function keyboardFocus(el: HTMLElement): boolean {
  try {
    return el.matches(':focus-visible');
  } catch {
    // An engine without the selector: treat every focus as keyboard focus.
    return true;
  }
}

/** Whether a scrolling ancestor cuts `el` off, or it is outside the window. */
function clipped(el: HTMLElement): boolean {
  const r = el.getBoundingClientRect();
  if (r.top < 0 || r.left < 0 || r.bottom > window.innerHeight || r.right > window.innerWidth)
    return true;
  for (let a = el.parentElement; a !== null && a !== document.body; a = a.parentElement) {
    if (a.scrollHeight <= a.clientHeight && a.scrollWidth <= a.clientWidth) continue;
    const c = a.getBoundingClientRect();
    if (r.top < c.top || r.bottom > c.bottom || r.left < c.left || r.right > c.right) return true;
  }
  return false;
}

let quiet = false;

/**
 * Focus `el` and scroll nothing. `preventScroll` alone stops the browser's
 * own scroll, not the one above: a focus the app moves is `:focus-visible`
 * too when the last one was.
 */
export function focusInPlace(el: HTMLElement): void {
  quiet = true;
  try {
    el.focus({ preventScroll: true });
  } finally {
    quiet = false;
  }
}

/** Install once for the document: every table focus goes through it. */
export function installReveal(doc: Document): () => void {
  const on = (e: FocusEvent) => {
    // Keyboard focus only: a click is not scrolled, nor `focusInPlace`.
    if (quiet) return;
    if (e.target instanceof HTMLElement && keyboardFocus(e.target)) revealFocused(e.target);
  };
  doc.addEventListener('focusin', on);
  return () => {
    doc.removeEventListener('focusin', on);
  };
}
