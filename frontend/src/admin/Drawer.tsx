import { useEffect, useId, useRef, type ReactNode, type RefObject } from 'react';
import { useMedia } from '../ui/hooks';
import { Icon } from '../ui/Icon';
import { loopTab } from '../ui/popover';
import ui from '../ui/ui.module.css';
import styles from './Admin.module.css';

/** Where it opens over the page (Admin.module.css). */
const OVER = '(width < 1440px)';

/** The detail of a row: beside the table, or over the page where it does not fit. */
export function Drawer({
  title,
  caption,
  openerRef,
  onClose,
  children,
}: {
  title: string;
  caption: string;
  /**
   * The button that opened it; none when it opened with the page, or by a link of another
   * section. Not what has the focus: that is the row of the drawer this one took the place of.
   */
  openerRef: RefObject<HTMLElement | null>;
  onClose: () => void;
  children: ReactNode;
}) {
  const id = useId();
  const over = useMedia(OVER);
  const panel = useRef<HTMLDivElement>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  const close = useRef(onClose);
  useEffect(() => {
    close.current = onClose;
  });
  useEffect(() => {
    // With no button to go back to, closed, it leaves the focus on its row.
    const from =
      openerRef.current ??
      document.querySelector('main tr[data-chosen] [aria-expanded="true"]') ??
      document.activeElement;
    heading.current?.focus();
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && !e.defaultPrevented) close.current();
    };
    document.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('keydown', onKey);
      if (from instanceof HTMLElement) from.focus();
    };
  }, [openerRef]);
  return (
    <div
      ref={panel}
      role={over ? 'dialog' : 'complementary'}
      aria-modal={over || undefined}
      aria-labelledby={id}
      className={styles.drawer}
      onKeyDown={(e) => {
        if (over) loopTab(e, panel.current);
      }}
    >
      <div className={styles.drawerHead}>
        <h2 ref={heading} id={id} tabIndex={-1} className={`${ui.title} ${styles.flat}`}>
          {title}
        </h2>
        <span className={ui.spacer} />
        <button type="button" className={styles.iconButton} aria-label="Close" onClick={onClose}>
          <Icon name="close" />
        </button>
      </div>
      <p className={`${ui.caption} ${ui.muted} ${styles.flat}`}>{caption}</p>
      {children}
    </div>
  );
}
