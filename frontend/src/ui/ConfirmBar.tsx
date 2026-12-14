// The in-app confirm (never `window.confirm`): Close all, Cancel all, a
// price far from the market, and a trigger that would fire at once.
import { useEffect, useRef, type RefObject } from 'react';
import styles from './Trading.module.css';
import ui from './ui.module.css';

/** The in-app confirm of a risky action: the safe answer (Keep) has the focus. */
export function ConfirmBar({
  text,
  detail,
  action,
  label = action,
  cancel = 'Keep',
  onConfirm,
  onCancel,
  onCancelClick = onCancel,
  openerRef,
  className = '',
}: {
  text: string;
  detail: readonly string[];
  action: string;
  /** The dialog's name, when the action's label is too short to say what it does. */
  label?: string;
  /** The safe answer's label: what it does where "Keep" would be ambiguous. */
  cancel?: string;
  onConfirm: () => void;
  /** Escape, and the safe answer unless `onCancelClick` is given. */
  onCancel: () => void;
  /** The safe answer's click, when it goes somewhere (Edit trigger: to the field). */
  onCancelClick?: () => void;
  /**
   * The button that opened the confirm, set by its click handler: a mouse
   * click does not focus a button in Safari or Firefox on macOS, so the
   * focused element is no guide there.
   */
  openerRef?: RefObject<HTMLElement | null> | undefined;
  /** Where it is drawn: over the rows above a ticket's submit (`confirmOver`), so nothing moves. */
  className?: string | undefined;
}) {
  // The safe answer has the focus: Enter on an opened confirm keeps, never acts.
  const keep = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    // The button that opened the confirm gets the focus back when it goes
    // (Esc, Keep or the action), as a run overlay gives it back: the
    // cleanup runs after the commit that removed the bar.
    const opener = openerRef?.current ?? document.activeElement;
    keep.current?.focus();
    return () => {
      const now = document.activeElement;
      if (now !== null && now !== document.body) return;
      if (
        opener instanceof HTMLElement &&
        opener !== document.body &&
        opener.isConnected &&
        !(opener as HTMLButtonElement).disabled
      )
        opener.focus({ preventScroll: true });
    };
  }, [openerRef]);
  return (
    <div
      className={`${ui.notice} ${styles.confirm} ${className}`}
      role="alertdialog"
      aria-label={label}
      onKeyDown={(e) => {
        if (e.key !== 'Escape') return;
        // Escape answers the confirm only: a popover around it stays open.
        e.stopPropagation();
        onCancel();
      }}
    >
      <span>
        <strong>{text}</strong>
        {detail.map((d) => (
          <span key={d} className={`${ui.caption} ${ui.secondary} ${styles.confirmLine}`}>
            {d}
          </span>
        ))}
      </span>
      <span className={styles.confirmActions}>
        <button
          ref={keep}
          type="button"
          className={`${ui.button} ${ui.secondaryButton} ${ui.small}`}
          onClick={onCancelClick}
        >
          {cancel}
        </button>
        <button
          type="button"
          className={`${ui.button} ${ui.small} ${ui.sellButton}`}
          onClick={onConfirm}
        >
          {action}
        </button>
      </span>
    </div>
  );
}
