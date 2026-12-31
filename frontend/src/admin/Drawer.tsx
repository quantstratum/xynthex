import { useEffect, useId, useRef, type ReactNode } from 'react';
import { Icon } from '../ui/Icon';
import ui from '../ui/ui.module.css';
import styles from './Admin.module.css';

/** The detail of a row: beside the table, or over the page where it does not fit. */
export function Drawer({
  title,
  caption,
  onClose,
  children,
}: {
  title: string;
  caption: string;
  onClose: () => void;
  children: ReactNode;
}) {
  const id = useId();
  const heading = useRef<HTMLHeadingElement>(null);
  const close = useRef(onClose);
  useEffect(() => {
    close.current = onClose;
  });
  useEffect(() => {
    const from = document.activeElement;
    heading.current?.focus();
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') close.current();
    };
    document.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('keydown', onKey);
      if (from instanceof HTMLElement) from.focus();
    };
  }, []);
  return (
    <aside className={styles.drawer} aria-labelledby={id}>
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
    </aside>
  );
}
