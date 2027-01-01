import {
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  type ComponentProps,
  type ReactNode,
  type RefObject,
  type SyntheticEvent,
} from 'react';
import { loopTab } from '../ui/popover';
import ui from '../ui/ui.module.css';
import styles from './Admin.module.css';

/** A labelled text field with its problem under it. */
export function TextField({
  label,
  hint,
  error = null,
  onValue,
  ...input
}: {
  label: string;
  hint?: string;
  error?: string | null;
  onValue: (v: string) => void;
} & Omit<ComponentProps<'input'>, 'onChange'>) {
  const id = useId();
  return (
    <div className={ui.field}>
      <label className={ui.fieldLabel} htmlFor={id}>
        <span>{label}</span>
        {hint !== undefined && (
          <span id={`${id}-hint`} className={styles.fieldHint}>
            {hint}
          </span>
        )}
      </label>
      <span className={`${ui.inputBox} ${styles.textBox}`}>
        <input
          {...input}
          id={id}
          className={styles.textInput}
          autoCapitalize="none"
          spellCheck={false}
          aria-invalid={error !== null}
          aria-describedby={
            error !== null ? `${id}-error` : hint === undefined ? undefined : `${id}-hint`
          }
          onChange={(e) => {
            onValue(e.target.value);
          }}
        />
      </span>
      {error !== null && (
        <span id={`${id}-error`} role="alert" className={`${ui.caption} ${ui.fieldError}`}>
          {error}
        </span>
      )}
    </div>
  );
}

/** The browser tab's title while the caller is on screen. */
export function useTitle(title: string): void {
  useEffect(() => {
    document.title = `${title} · Xynthex Admin`;
  }, [title]);
}

/** Submits without the page's own navigation. */
export const onSubmit = (run: () => Promise<void>) => (e: SyntheticEvent) => {
  e.preventDefault();
  void run();
};

/**
 * A dialog over the panel: Escape closes it and the focus goes back to the
 * button that opened it, or where it was if that one is gone. WebKit does not
 * focus a button as it is clicked, so the button has to be told.
 */
export function Dialog({
  title,
  openerRef,
  onClose,
  children,
}: {
  title: string;
  openerRef: RefObject<HTMLElement | null>;
  onClose: () => void;
  children: ReactNode;
}) {
  const id = useId();
  const panel = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const opener = openerRef.current;
    const from = opener?.isConnected === true ? opener : document.activeElement;
    const el = panel.current;
    (el?.querySelector<HTMLElement>('[data-first], input') ?? el)?.focus();
    return () => {
      if (from instanceof HTMLElement) from.focus();
    };
  }, [openerRef]);
  return (
    <div className={styles.backdrop}>
      <div
        ref={panel}
        role="dialog"
        aria-modal="true"
        aria-labelledby={id}
        tabIndex={-1}
        className={styles.dialog}
        onKeyDown={(e) => {
          if (e.key === 'Escape') {
            // Only this: a drawer under it stays open.
            e.preventDefault();
            onClose();
          }
          loopTab(e, panel.current);
        }}
      >
        <h2 id={id} className={`${ui.title} ${styles.flat}`}>
          {title}
        </h2>
        {children}
      </div>
    </div>
  );
}

/** Rows on their way. */
export function Loading({ what }: { what: string }) {
  return (
    <div className={styles.state} role="status">
      {[0, 1, 2, 3].map((n) => (
        <span key={n} className={styles.skeleton} aria-hidden="true" />
      ))}
      <span className={`${ui.caption} ${ui.muted}`}>{`Loading ${what}…`}</span>
    </div>
  );
}

/** What did not load, and the way to ask again. */
export function LoadError({
  what,
  why,
  onRetry,
}: {
  what: string;
  why: string;
  onRetry: () => void;
}) {
  const box = useRef<HTMLDivElement>(null);
  // Its button goes with it: the focus passes to the section's title.
  useLayoutEffect(() => {
    const el = box.current;
    return () => {
      if (el?.contains(document.activeElement) === true)
        document.querySelector<HTMLElement>('main h1')?.focus();
    };
  }, []);
  return (
    <div ref={box} className={styles.state} role="alert">
      <div className={ui.heading}>{`Could not load ${what}`}</div>
      <p className={`${ui.label} ${ui.secondary} ${styles.flat}`}>{why}</p>
      <button type="button" className={`${ui.button} ${ui.secondaryButton}`} onClick={onRetry}>
        Try again
      </button>
    </div>
  );
}
