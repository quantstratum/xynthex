// The in-app confirm (never `window.confirm`): Close all, Cancel all, a
// price far from the market, and a trigger that would fire at once.
import { useEffect, useRef, type RefObject } from 'react';
import styles from './Trading.module.css';
import ui from './ui.module.css';

/** The in-app confirm of a risky action: the safe answer (Keep) has the focus. */
const current = (r: RefObject<HTMLElement | null> | undefined): HTMLElement | null =>
  r?.current ?? null;

export function ConfirmBar({
  text,
  short,
  detail,
  action,
  label = action,
  cancel = 'Keep',
  onConfirm,
  onCancel,
  onCancelClick = onCancel,
  openerRef,
  over = false,
  row = false,
}: {
  text: string;
  /**
   * The one line shown over a ticket's rows (`over`), short enough for the
   * narrowest ticket (312 px): `text` and `detail` are then in its title.
   */
  short?: string | undefined;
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
  /**
   * Drawn over the rows above a ticket's submit (`confirmOver`), so nothing
   * moves, and compact (QA 66): one line and the buttons under it, the
   * detail in its title, so it covers the preview and options rows only,
   * never the price or the quantity.
   */
  over?: boolean;
  /**
   * With `over`: the line and the buttons side by side, in the one row
   * above the submit (the Stop tab's options), so the preview line above
   * it, which says why it asks, stays in view.
   */
  row?: boolean;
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
      // The bar took the opener's place: it is a new element now (QA N101).
      const back = current(openerRef) ?? opener;
      if (
        back instanceof HTMLElement &&
        back !== document.body &&
        back.isConnected &&
        !(back as HTMLButtonElement).disabled
      )
        back.focus({ preventScroll: true });
    };
  }, [openerRef]);
  return (
    <div
      className={`${ui.notice} ${styles.confirm} ${over ? styles.confirmOver : ''} ${over && row ? styles.confirmRow : ''}`}
      role="alertdialog"
      aria-label={label}
      onKeyDown={(e) => {
        if (e.key !== 'Escape') return;
        // Escape answers the confirm only: a popover around it stays open.
        e.stopPropagation();
        onCancel();
      }}
    >
      {over ? (
        // The whole text and the detail are in the line's title (the
        // buttons keep their own), and read by a screen reader.
        <span className={styles.oneLine} title={[text, ...detail].join('\n')}>
          <strong>{short ?? text}</strong>
          <span className={ui.srOnly}>
            {' '}
            {[...(short === undefined ? [] : [text]), ...detail].join(' ')}
          </span>
        </span>
      ) : (
        <span>
          <strong>{text}</strong>
          {detail.map((d) => (
            <span key={d} className={`${ui.caption} ${ui.secondary} ${styles.confirmLine}`}>
              {d}
            </span>
          ))}
        </span>
      )}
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
          className={`${ui.button} ${ui.small} ${ui.dangerButton}`}
          onClick={onConfirm}
        >
          {action}
        </button>
      </span>
    </div>
  );
}
