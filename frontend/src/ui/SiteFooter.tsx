import quantstratumLogo from './quantstratum.png';
import styles from './App.module.css';

/** The Xynthex release this page was built from. */
export const XYNTHEX_VERSION: string = __XYNTHEX_VERSION__;

/**
 * The page footer: the maker (QuantStratum's mark and a link to its site)
 * and the Xynthex release. `compact` is the terminal's one-line strip.
 */
export function SiteFooter({ compact = false }: { compact?: boolean }) {
  const size = compact ? 14 : 24;
  return (
    <footer className={compact ? `${styles.footer} ${styles.footerCompact}` : styles.footer}>
      <span className={styles.footerMaker}>
        <img src={quantstratumLogo} alt="" width={size} height={size} />
        <span>
          Built by <strong>QuantStratum</strong> ·{' '}
          <a href="https://quantstratum.com" target="_blank" rel="noopener noreferrer">
            quantstratum.com ↗
          </a>
        </span>
      </span>
      <span className={styles.footerVersion}>Xynthex v{XYNTHEX_VERSION}</span>
    </footer>
  );
}
