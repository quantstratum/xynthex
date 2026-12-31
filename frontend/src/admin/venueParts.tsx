import { type ReactNode } from 'react';
import ui from '../ui/ui.module.css';
import { LoadError, Loading } from './parts';
import {
  signedMoney,
  signedXyz,
  signOf,
  noRunText,
  STATES,
  waitingText,
  type Account,
  type Live,
  type Reading,
  type Run,
} from './venue';
import styles from './Admin.module.css';

/** The head of a section that reads the venue: its age, and what is wrong. */
export function VenueHead({
  title,
  live,
  children,
}: {
  title: string;
  live: Live;
  children?: ReactNode;
}) {
  const { reading, failed } = live;
  return (
    <header className={styles.head}>
      <h1 tabIndex={-1} className={`${ui.title} ${styles.flat}`}>
        {title}
      </h1>
      {reading !== null && (
        <span className={`${ui.caption} ${failed === null ? ui.muted : styles.warn}`}>
          {failed === null
            ? `Updated ${clock(reading.at)} UTC · every 2 s`
            : `Not updating since ${clock(reading.at)} UTC`}
        </span>
      )}
      {children}
    </header>
  );
}

const clock = (ms: number) => new Date(ms).toISOString().slice(11, 19);

/** The section once there is something to show of the venue. */
export function WithVenue({
  live,
  children,
}: {
  live: Live;
  children: (reading: Reading) => ReactNode;
}) {
  const { reading, failed, retry } = live;
  if (reading !== null) return children(reading);
  return (
    <section className={styles.panel}>
      {failed === null ? (
        <Loading what="the venue" />
      ) : (
        <LoadError what="the venue" why={failed} onRetry={retry} />
      )}
    </section>
  );
}

/** While the next run waits for the verification of an earlier one: which one. */
export function Waiting({ run }: { run: Run | null }) {
  const why = run === null ? null : waitingText(run);
  return why === null ? null : (
    <p role="status" className={`${ui.notice} ${styles.flat}`}>
      {why}
    </p>
  );
}

const FILLS = 'This page fills by itself when a run opens.';

/** While there is no run to show: why, as far as the panel knows. */
export function NoRun({ of }: { of: Reading }) {
  return (
    <section className={styles.panel}>
      <div className={styles.state} role="status">
        <div className={ui.heading}>No live run</div>
        <p className={`${ui.label} ${ui.secondary} ${styles.flat}`}>
          {`${noRunText(of)} ${FILLS}`}
        </p>
      </div>
    </section>
  );
}

/** Over the figures of the last run while there is none. */
export const BetweenRuns = ({ of, figures }: { of: Reading; figures: boolean }) => (
  <p role="status" className={`${ui.notice} ${styles.flat}`}>
    {`${noRunText(of)} ${figures ? 'These are the last figures. ' : ''}${FILLS}`}
  </p>
);

/** A figure with the colour of its sign; one shown as zero has none. */
function Signed({ sign, text }: { sign: number; text: string }) {
  const tone = !/[1-9]/.test(text) ? ui.secondary : sign > 0 ? ui.buy : ui.sell;
  return <span className={tone}>{text}</span>;
}
export const Pnl = ({ of }: { of: string }) => <Signed sign={signOf(of)} text={signedMoney(of)} />;
export const Net = ({ of }: { of: string }) => <Signed sign={signOf(of)} text={signedXyz(of)} />;

export function StateBadge({ of }: { of: Account | undefined }) {
  if (of === undefined) return <span className={ui.badge}>No data</span>;
  const look = {
    healthy: styles.badgeOk,
    reduceOnly: styles.badgeWarn,
    default: styles.badgeError,
  };
  return <span className={`${ui.badge} ${look[of.state]}`}>{STATES[of.state]}</span>;
}

/** Names and values, one per line. */
export function Facts({ rows }: { rows: readonly (readonly [string, ReactNode])[] }) {
  return (
    <dl className={styles.facts}>
      {rows.map(([name, value]) => (
        <div key={name}>
          <dt>{name}</dt>
          <dd className={ui.num}>{value}</dd>
        </div>
      ))}
    </dl>
  );
}
