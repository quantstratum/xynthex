import type { PublicStatus } from '../client/status';
import type { MarketStore } from '../store/market';
import { formatLagMs, formatSimTime, formatSpeed } from '../units';
import { useStoreKey } from './hooks';
import ui from './ui.module.css';
import styles from './Views.module.css';

/**
 * Simulated time and wall lag, shown apart (plan row 18; gateway.md 3.3):
 * the first is the venue's clock, the second a wall duration of this run.
 */
export function Clock({
  store,
  fallback = null,
}: {
  store: MarketStore;
  /**
   * The public run status, read while the stream is down or the run ended:
   * with no `runStatus` (a page loaded during the seal), its `t` and `k`.
   */
  fallback?: PublicStatus | null;
}) {
  useStoreKey(store, 'clock');
  useStoreKey(store, 'run');
  const run = store.runStatus();
  const raw = store.simulatedTime() ?? (run === null ? (fallback?.t ?? null) : null);
  // Before the run has a time the frames say 0 (the epoch), or a time
  // before the run's start: no real time yet (QA r8 c).
  const start = run?.startT ?? fallback?.startT;
  const t = raw === null || raw === 0n || (start !== undefined && raw < start) ? null : raw;
  const k = run === null ? fallback?.k : undefined;
  return (
    <span role="group" aria-label="clock">
      <span title="simulated time (UTC)">
        sim {t === null ? '—' : <SimTime text={formatSimTime(t)} />}
      </span>{' '}
      <span
        className={styles.wall}
        data-part="wall"
        title="Simulation speed against wall time, and how far the venue is behind it"
      >
        {run === null && k !== undefined ? (
          `speed ${formatSpeed(k)}${fallback?.phase === 'sealing' || fallback?.phase === 'ended' ? ' · ended' : ''}`
        ) : run === null ? (
          // No runStatus yet: serve sends it with the welcome; a gateway
          // without a run clock sends it once the driver knows k.
          <span title="Speed and lag come with the first run status">speed — lag —</span>
        ) : (
          <>
            {`speed ${formatSpeed(run.k)}  lag ${formatLagMs(run.lagNs)}${
              run.sealed || store.runEnded() ? ' · ended' : ''
            }`}
            {behind(run.lagNs, run.sealed || store.runEnded()) && (
              <span
                className={styles.behind}
                title="The venue is dispatching this far behind its wall schedule: the run ends that much later"
              >
                {`  behind by ${formatLagMs(run.lagNs)}`}
              </span>
            )}
            {/* Announced when the warning starts or stops, not at each new
                figure: the figure above stays out of the live region. */}
            <span className={ui.srOnly} role="status">
              {behind(run.lagNs, run.sealed || store.runEnded())
                ? 'The venue is behind its wall schedule'
                : ''}
            </span>
          </>
        )}
      </span>
    </span>
  );
}

/** A lag past which the header warns: the venue is behind its wall schedule. */
export const BEHIND_NS = 5_000_000_000n;

/** True when a live run's lag is past [`BEHIND_NS`]. */
export const behind = (lagNs: bigint, ended: boolean): boolean => !ended && lagNs >= BEHIND_NS;

/** `YYYY-MM-DD HH:MM:SS.mmm` with the date in its own part (the compact header hides it). */
function SimTime({ text }: { text: string }) {
  const [date = '', time = ''] = text.split(' ');
  return (
    <>
      <span data-part="date">{date} </span>
      {time}
    </>
  );
}
