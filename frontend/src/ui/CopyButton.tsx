// A Copy button that always answers (QA 40). When the clipboard takes the
// text it reads "Copied ✓" for COPIED_MS. Where it cannot be written (no
// clipboard API outside a secure context, or a write the browser refuses:
// the permission was denied, the page was not focused), the text is
// selected on the page and the button says which keys copy it. Each
// outcome is announced in a polite live region beside the button.

import { useEffect, useLayoutEffect, useState, type RefObject } from 'react';
import ui from './ui.module.css';

/** How long "Copied ✓" stays. */
export const COPIED_MS = 1500;
/** How long the "Press ⌘C" hint stays (the text stays selected). */
export const COPY_HINT_MS = 4000;

/** The keys that copy a selection on this platform. */
export function copyKeys(platform: string): string {
  return /Mac|iPhone|iPad|iPod/i.test(platform) ? '⌘C' : 'Ctrl+C';
}

const platformOf = (): string =>
  typeof navigator === 'undefined'
    ? ''
    : ((navigator as Navigator & { userAgentData?: { platform?: string } }).userAgentData
        ?.platform ?? navigator.platform);

/** Select the text of `el` on the page, so the copy keys take it. */
function selectText(el: HTMLElement | null): void {
  if (el === null) return;
  const sel = window.getSelection();
  if (sel === null) return;
  sel.removeAllRanges();
  const range = document.createRange();
  range.selectNodeContents(el);
  sel.addRange(range);
}

/** Write `text` to the clipboard: false when there is no clipboard API or it refuses. */
async function writeClipboard(text: string): Promise<boolean> {
  // Absent outside a secure context, whatever the DOM types say.
  const clip: Partial<Clipboard> | undefined =
    typeof navigator === 'undefined' ? undefined : navigator.clipboard;
  if (clip?.writeText === undefined) return false;
  try {
    await clip.writeText(text);
    return true;
  } catch {
    return false;
  }
}

/** Idle, copied, or the text selected for the copy keys. */
export type CopyState = 'idle' | 'copied' | 'select';

export function CopyButton({
  text,
  target,
  what,
  label = 'Copy',
  className,
  ariaLabel,
  onState,
}: {
  /** What goes on the clipboard. */
  text: string;
  /** The element that shows the text: selected when the clipboard refuses. */
  target: RefObject<HTMLElement | null>;
  /** What is copied, for the announcement ("the WebSocket endpoint"). */
  what: string;
  label?: string;
  className?: string | undefined;
  ariaLabel?: string | undefined;
  /** Each change of state (a caller may show the full text while it is selected). */
  onState?: ((s: CopyState) => void) | undefined;
}) {
  const [state, setState] = useState<CopyState>('idle');
  // Bumped by each click, so a second click restarts the timer.
  const [clicks, setClicks] = useState(0);
  useEffect(() => {
    if (state === 'idle') return;
    const t = setTimeout(
      () => {
        setState('idle');
        onState?.('idle');
      },
      state === 'copied' ? COPIED_MS : COPY_HINT_MS,
    );
    return () => {
      clearTimeout(t);
    };
  }, [state, clicks, onState]);
  // Selected once the DOM shows what is to be copied (the caller may have
  // swapped it in on the same render).
  useLayoutEffect(() => {
    if (state === 'select') selectText(target.current);
  }, [state, clicks, target]);
  const keys = copyKeys(platformOf());
  const shown = state === 'copied' ? 'Copied ✓' : state === 'select' ? `Press ${keys}` : label;
  const said =
    state === 'copied'
      ? `Copied ${what}`
      : state === 'select'
        ? `${what.charAt(0).toUpperCase()}${what.slice(1)} selected: press ${keys} to copy`
        : '';
  return (
    <>
      <button
        type="button"
        className={className}
        aria-label={ariaLabel}
        data-state={state}
        onClick={() => {
          void writeClipboard(text).then((ok) => {
            const next = ok ? 'copied' : 'select';
            setState(next);
            setClicks((n) => n + 1);
            onState?.(next);
          });
        }}
      >
        {shown}
      </button>
      <span className={ui.srOnly} role="status" aria-live="polite">
        {said}
      </span>
    </>
  );
}
