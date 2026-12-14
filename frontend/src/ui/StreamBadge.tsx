import type { StreamState } from '../store/market';
import styles from './StreamBadge.module.css';

const LABEL: Record<StreamState, string> = {
  live: 'Live',
  syncing: 'Syncing',
  disconnected: 'Disconnected',
  idle: 'Not watched',
  error: 'Error',
};

/** The truthful stream state: `disconnected` wins over every other state. */
export function StreamBadge({
  state,
  compact = false,
}: {
  state: StreamState;
  /** A dot under 1440 px, and at any width when not live (a tight header); the label as its title. */
  compact?: boolean;
}) {
  return (
    <span
      className={`${styles.badge} ${styles[state]} ${compact ? styles.compact : ''}`}
      role="status"
      aria-label={`stream ${state}`}
      title={compact ? LABEL[state] : undefined}
    >
      <span className={styles.label}>{LABEL[state]}</span>
    </span>
  );
}
