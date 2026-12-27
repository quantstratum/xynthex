// The run before this one and its verification (XM8-21,
// `docs/design/seal-async.md` 3): a run is closed when it ends and
// verified in the background, so its results are provisional until then,
// and not final when the verification fails or cannot be done.

import { useCallback, useEffect, useId, useRef, useState } from 'react';
import type { PreviousRun } from '../wire/messages';
import { shortRunId, type RunBrief } from './RunPill';
import styles from './PreviousRun.module.css';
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
 * run that failed or could not be verified is the run pill's mark instead.
 */
export function PreviousRunNote({ previous }: { previous: PreviousRun | undefined }) {
  if (previous === undefined || ended(previous)) return null;
  const text = previousRunText(previous);
  return text === null ? null : <p className={`${ui.caption} ${ui.secondary}`}>{text}</p>;
}

const runs = (n: number): string => (n === 1 ? '1 earlier run' : `${String(n)} earlier runs`);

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
  return parts.length === 0 ? null : parts.join('; ');
}

/** What the run pill's verification mark says (QA 55, Figma RunVerificationPopover). */
export interface VerificationNote {
  /** The popover's title and the mark's name: "1 earlier run could not be verified". */
  readonly title: string;
  /** `error` when a run failed its verification, else `sealing` (could not be verified). */
  readonly tone: 'error' | 'sealing';
  /** The runs known by id (the previous one), each with why, in words. */
  readonly runs: readonly { readonly id: string; readonly why: string }[];
  /** The closing line: what it means, and that there is nothing to do. */
  readonly closing: string;
}

/**
 * The runs that failed or could not be verified, as the run pill's mark
 * says them, or `null` when there are none. A deploy that cuts a run
 * leaves it unverifiable by design (the new build cannot replay what
 * another recorded): no banner, a mark on the pill with the detail in its
 * popover. A failed verification is the same mark in the error colour.
 */
export function verificationNote(
  previous: PreviousRun | undefined,
  mismatches: number | undefined,
  unverifiable: number | undefined,
): VerificationNote | null {
  const own = ended(previous) ? previous : undefined;
  const ownTitle =
    own === undefined
      ? null
      : own.verification === 'mismatch'
        ? `Run ${shortRunId(own.runId)} failed verification`
        : `Run ${shortRunId(own.runId)} could not be verified`;
  const earlier = earlierFailuresText(previous, mismatches, unverifiable);
  const title = [ownTitle, earlier].filter((x): x is string => x !== null).join('; ');
  if (title === '') return null;
  const failed = (mismatches ?? 0) > 0 || own?.verification === 'mismatch';
  const count =
    Math.max(mismatches ?? 0, own?.verification === 'mismatch' ? 1 : 0) +
    Math.max(unverifiable ?? 0, own?.verification === 'unverifiable' ? 1 : 0);
  const its = count > 1 ? 'Their' : 'Its';
  return {
    title,
    tone: failed ? 'error' : 'sealing',
    runs:
      own === undefined
        ? []
        : [
            {
              id: shortRunId(own.runId),
              why:
                own.verification === 'mismatch'
                  ? 'its replay did not match its recorded results'
                  : own.reason === undefined
                    ? 'no reason given'
                    : (UNVERIFIABLE_WHY[own.reason] ?? own.reason),
            },
          ],
    closing: `${its} results are ${failed ? 'not final' : 'provisional, not final'}. Nothing for you to do: this run trades normally.`,
  };
}

const SEEN_KEY = 'xynthex.runNoticeSeen';
const readSeen = (): boolean => {
  try {
    return sessionStorage.getItem(SEEN_KEY) === '1';
  } catch {
    return false;
  }
};

/**
 * The run pill's menu (Figma RunVerificationPopover): a button over the
 * whole pill, named as its popover's title, which opens the popover on
 * hover, focus or click; Escape or a click outside closes it. A 6 px dot
 * marks the pill until the menu was opened once in this browser session.
 */
export function RunVerificationMark({
  note,
  run,
}: {
  /** `null` when every past run is verified: the popover has the time alone (QA N131). */
  note: VerificationNote | null;
  /** This run: a phone's pill leaves its time out (QA N127), and the button is named by it. */
  run?: RunBrief;
}) {
  const left = run?.left ?? null;
  const [open, setOpen] = useState(false);
  const [seen, setSeen] = useState(readSeen);
  /** Opened by a click: it stays when the pointer leaves. */
  const pinned = useRef(false);
  const hovered = useRef(false);
  const show = () => {
    setOpen(true);
    if (note === null) return;
    setSeen(true);
    try {
      sessionStorage.setItem(SEEN_KEY, '1');
    } catch {
      // No storage: the dot comes back with a reload.
    }
  };
  const wrap = useRef<HTMLSpanElement>(null);
  const id = useId();
  const close = useCallback(() => {
    pinned.current = false;
    setOpen(false);
  }, []);
  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') close();
    };
    const onDown = (e: MouseEvent) => {
      const t = e.target as Node | null;
      if (t !== null && wrap.current?.contains(t) !== true) close();
    };
    document.addEventListener('keydown', onKey);
    document.addEventListener('mousedown', onDown);
    return () => {
      document.removeEventListener('keydown', onKey);
      document.removeEventListener('mousedown', onDown);
    };
  }, [open, close]);
  return (
    <span
      ref={wrap}
      className={styles.wrap}
      onMouseEnter={() => {
        hovered.current = true;
        show();
      }}
      onMouseLeave={() => {
        hovered.current = false;
        if (!pinned.current) setOpen(false);
      }}
    >
      <button
        type="button"
        className={styles.mark}
        data-tone={note?.tone}
        aria-label={[run?.name, note?.title].filter((x) => x !== undefined).join(', ')}
        aria-expanded={open}
        aria-controls={open ? id : undefined}
        onFocus={() => {
          show();
        }}
        onBlur={() => {
          if (!hovered.current) close();
        }}
        onClick={() => {
          if (open && pinned.current) {
            close();
            return;
          }
          pinned.current = true;
          show();
        }}
      >
        {note !== null && !seen && <span className={styles.unseen} data-testid="run-notice-dot" />}
      </button>
      {open && (
        <span id={id} role="tooltip" className={styles.popover}>
          {left !== null && (
            <span className={`${ui.caption} ${styles.left}`}>
              This run ends in <span className={ui.num}>{left}</span>
            </span>
          )}
          {note !== null && (
            <>
              <span className={`${ui.label} ${styles.title}`}>{note.title}</span>
              {note.runs.map((r) => (
                <span key={r.id} className={styles.run}>
                  <span className={ui.num}>Run {r.id}</span>
                  <span className={`${ui.caption} ${ui.secondary}`}>{r.why}</span>
                </span>
              ))}
              <span className={`${ui.caption} ${ui.secondary}`}>{note.closing}</span>
            </>
          )}
        </span>
      )}
    </span>
  );
}

/** Why the run has not started: the backlog of runs to verify. */
export function waitingText(on: string | undefined): string {
  const which = on === undefined ? 'a past run' : `run ${shortRunId(on)}`;
  return `The next run starts once ${which} is verified.`;
}

/** The fills export's description, after its visible "Provisional". */
export const PROVISIONAL_EXPORT = "this run's results are verified after it ends";
