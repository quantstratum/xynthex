// The run before this one and its verification (XM8-21,
// `docs/design/seal-async.md` 3): a run is closed when it ends and
// verified in the background, so its results are provisional until then,
// and not final when the verification fails or cannot be done.

import type { PreviousRun } from '../wire/messages';
import { shortRunId } from './RunPill';
import ui from './ui.module.css';

/** Why a run could not be verified, in words; an unknown reason as sent. */
const UNVERIFIABLE_WHY: Readonly<Record<string, string>> = {
  build: 'it was recorded by another build',
  inputs: 'its inputs do not read back',
  config: 'its configuration does not read back',
  replay: 'its replay failed',
  io: 'its files could not be read or written',
};

/** "Run 7f3a·0142 verifying", or `null` for an unknown state. */
export function previousRunText(p: PreviousRun): string | null {
  const run = `Run ${shortRunId(p.runId)}`;
  switch (p.verification) {
    case 'verifying':
      return `${run} verifying: its results are provisional`;
    case 'verified':
      return `${run} verified`;
    case 'mismatch':
      return `${run} failed verification: its results are not final`;
    case 'unverifiable': {
      const why =
        p.reason === undefined ? 'no reason given' : (UNVERIFIABLE_WHY[p.reason] ?? p.reason);
      return `${run} could not be verified: ${why}; its results are not final`;
    }
    default:
      return null;
  }
}

/** The run ended in a state that lasts: failed, or not verifiable. */
const ended = (p: PreviousRun | undefined): p is PreviousRun =>
  p?.verification === 'mismatch' || p?.verification === 'unverifiable';

/**
 * The previous run's state as a caption (the login card, Portfolio); a
 * run that failed or could not be verified is the banner's instead.
 */
export function PreviousRunNote({ previous }: { previous: PreviousRun | undefined }) {
  if (previous === undefined || ended(previous)) return null;
  const text = previousRunText(previous);
  return text === null ? null : <p className={`${ui.caption} ${ui.secondary}`}>{text}</p>;
}

const runs = (n: number): string => (n === 1 ? '1 earlier run' : `${n} earlier runs`);

/**
 * The failed runs other than the previous one: the counts of every run
 * directory that failed (`verifyMismatch`) or could not be verified
 * (`verifyUnverifiable`), less the previous run when it is one of them.
 */
export function earlierFailuresText(
  previous: PreviousRun | undefined,
  mismatches: number | undefined,
  unverifiable: number | undefined,
): string | null {
  const m = (mismatches ?? 0) - (previous?.verification === 'mismatch' ? 1 : 0);
  const u = (unverifiable ?? 0) - (previous?.verification === 'unverifiable' ? 1 : 0);
  const parts = [
    ...(m > 0 ? [`${runs(m)} failed verification`] : []),
    ...(u > 0 ? [`${runs(u)} could not be verified`] : []),
  ];
  return parts.length === 0 ? null : `${parts.join('; ')}: their results are not final`;
}

/**
 * A banner while the previous run, or any earlier one, failed its
 * verification or could not be verified. Polite: the state lasts the whole
 * run, and a remount must not interrupt.
 */
export function VerifyMismatchBanner({
  previous,
  mismatches,
  unverifiable,
}: {
  previous: PreviousRun | undefined;
  mismatches?: number | undefined;
  unverifiable?: number | undefined;
}) {
  const lines = [
    ...(ended(previous) ? [previousRunText(previous)] : []),
    earlierFailuresText(previous, mismatches, unverifiable),
  ].filter((l): l is string => l !== null);
  if (lines.length === 0) return null;
  return (
    <div className={`${ui.notice} ${ui.noticeError}`} role="status" aria-live="polite">
      {lines.join('. ')}
    </div>
  );
}

/** Why the run has not started: the backlog of runs to verify. */
export function waitingText(on: string | undefined): string {
  const which = on === undefined ? 'a past run' : `run ${shortRunId(on)}`;
  return `The next run starts once ${which} is verified.`;
}

/** The fills export's description, after its visible "Provisional". */
export const PROVISIONAL_EXPORT = "this run's results are verified after it ends";
