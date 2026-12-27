// The run state pill (phase, run id, wall countdown), shared by the top
// bar and the login card. Kept apart from the top bar so the login
// screen's bundle does not pull the trading screen in.

import { useEffect, useRef, useState, type ReactNode } from 'react';
import { wallNow } from '../client/serverClock';
import type { PublicStatus } from '../client/status';
import type { RunPhase } from '../store/run';
import { wallAheadNs, wallCountdown, wholeMinutes } from '../units';
import styles from './App.module.css';
import ui from './ui.module.css';

export const PHASE_LABEL: Record<RunPhase, string> = {
  starting: 'Starting',
  live: 'Live',
  sealing: 'Sealing',
};

/** A run id as the design writes it: the first 8 hex digits, `7f3a·0142`, no UUID hyphen. */
export function shortRunId(runId: string): string {
  const hex = runId.replaceAll('-', '').slice(0, 8);
  return hex.length > 4 ? `${hex.slice(0, 4)}·${hex.slice(4)}` : hex;
}

/** The run as the pill's mark says it (QA N131). */
export interface RunBrief {
  /** The time left, `mm:ss`; `null` when none is known. */
  readonly left: string | null;
  /** Its name for a screen reader: "Run 7f3a·0142, live, ends in 19 min". */
  readonly name: string;
}

/** In whole minutes: a name that changed each second would be read each second. */
function endsIn(ns: bigint): string {
  const min = wholeMinutes(ns);
  return min < 1n ? 'ends in under 1 min' : `ends in ${String(min)} min`;
}

/** The run state pill: phase, run id and the countdown the wire cannot give. */
export function RunStatePill({
  phase,
  runId,
  endWall,
  onEnd,
  mark,
}: {
  phase: RunPhase;
  runId: string | null;
  /** The run's end (or its running estimate) in wall time, from `runStatus`. */
  endWall?: bigint | undefined;
  /**
   * Called once when the countdown reaches 0 while still live; again only
   * after the countdown was seen ahead (a new run, or a later end). The
   * live `endWall` is an estimate recomputed on every answer, so it is no
   * key.
   */
  onEnd?: (() => void) | undefined;
  /**
   * Right after the phase, outside the live region: the verification mark
   * of past runs (QA 55), a button with its popover. A function gets the
   * time left, for the popover: a phone's pill leaves it out (QA N127).
   */
  mark?: ReactNode | ((run: RunBrief) => ReactNode);
}) {
  const [nowMs, setNowMs] = useState(() => wallNow());
  const counting = phase === 'live' && endWall !== undefined;
  useEffect(() => {
    if (!counting) return;
    const t = setInterval(() => {
      setNowMs(wallNow());
    }, 1000);
    return () => {
      clearInterval(t);
    };
  }, [counting]);
  useEffect(() => {
    if (!counting) return;
    // The first value now, not at the interval's first tick.
    const t = setTimeout(() => {
      setNowMs(wallNow());
    }, 0);
    return () => {
      clearTimeout(t);
    };
  }, [counting]);
  const left = counting ? wallCountdown(endWall, nowMs) : null;
  // At 0 (under a second left counts: it reads 00:00) the run is ending.
  const zero = left !== null && (!left.ahead || left.text === '00:00');
  // Latched: the live endWall is an estimate recomputed on every answer
  // (about now, at the end), so its jitter must not bring 00:00 or a new
  // countdown back. Cleared when the phase leaves live, when the run id
  // changes, and when the end moves more than 5 s ahead (a real extension).
  const [latched, setLatched] = useState(false);
  const [latchedRun, setLatchedRun] = useState(runId);
  const farAhead =
    phase === 'live' && endWall !== undefined && wallAheadNs(endWall, nowMs) > 5_000_000_000n;
  let latch = latched;
  if (latchedRun !== runId) {
    setLatchedRun(runId);
    latch = false;
  }
  if (phase !== 'live' || farAhead) latch = false;
  if (zero && phase === 'live') latch = true;
  if (latch !== latched) setLatched(latch);
  const ending = phase === 'live' && latch;
  const over = left !== null && !left.ahead;
  // The last minute: a phone's pill shows the time in place of its word.
  const final =
    counting && (ending || wallAheadNs(endWall, nowMs) < 60_000_000_000n) ? 'true' : undefined;
  const armed = useRef(true);
  useEffect(() => {
    if (left?.ahead === true) armed.current = true;
  });
  useEffect(() => {
    // A new run re-arms.
    armed.current = true;
  }, [runId]);
  useEffect(() => {
    if (!over || !armed.current) return;
    armed.current = false;
    onEnd?.();
  }, [over, onEnd]);
  return (
    <span
      className={styles.runState}
      data-phase={phase}
      data-final={final}
      title={runId === null || mark ? undefined : `run id ${runId}`}
    >
      {/* The live region holds the phase only: the countdown ticks every second outside it. */}
      <span className={styles.runStatus} role="status" aria-label={`run ${phase}`}>
        <span className={styles.dot} />
        <span className={ui.overline}>{PHASE_LABEL[phase]}</span>
      </span>
      {typeof mark === 'function'
        ? mark({
            left: left === null || ending ? null : left.text,
            name: [
              runId === null ? 'Run' : `Run ${shortRunId(runId)}`,
              PHASE_LABEL[phase].toLowerCase(),
              ...(counting && !ending ? [endsIn(wallAheadNs(endWall, nowMs))] : []),
            ].join(', '),
          })
        : mark}
      {runId !== null && (
        <>
          <span className={styles.sep} />
          <span className={`${ui.num} ${styles.runId}`}>run {shortRunId(runId)}</span>
        </>
      )}
      {left !== null && (
        <span
          role="group"
          className={`${ui.num} ${styles.countdown}`}
          title="Wall time left in the run (runStatus.endWall)"
          aria-label="wall time left in the run"
        >
          {/* At 0 the run is ending: the next status says how it ended. */}
          {ending ? 'ending…' : left.text}
        </span>
      )}
    </span>
  );
}

/**
 * The pill's phase from the public status: an ended run is sealing until
 * the next one starts. `null` when the status is unavailable or says no
 * phase.
 */
export function statusPillPhase(s: PublicStatus | null): RunPhase | null {
  if (s === null || s.phase === null) return null;
  return s.phase === 'ended' ? 'sealing' : s.phase;
}
