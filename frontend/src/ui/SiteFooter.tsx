import quantstratumLogo from './quantstratum.png';
import styles from './App.module.css';

/** The Xynthex release this page was built from. */
export const XYNTHEX_VERSION: string = __XYNTHEX_VERSION__;

/**
 * The page footer: the maker (QuantStratum's mark and a link to its site)
 * and the Xynthex release. `compact` is the terminal's one-line strip.
 */
export function SiteFooter({ compact = false }: { compact?: boolean }) {
  const size = compact ? 14 : 18;
  return (
    <footer className={compact ? `${styles.footer} ${styles.footerCompact}` : styles.footer}>
      <a
        className={styles.footerMaker}
        href="https://quantstratum.com"
        target="_blank"
        rel="noopener noreferrer"
      >
        <img src={quantstratumLogo} alt="" width={size} height={size} />
        <span>
          Built by <strong>QuantStratum</strong>
        </span>
        <span className={styles.footerUrl}>quantstratum.com</span>
      </a>
      <span className={styles.footerVersion}>Xynthex v{XYNTHEX_VERSION}</span>
    </footer>
  );
}
