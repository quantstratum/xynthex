import { useState, type RefObject } from 'react';
import { formatSpeed, publishedFromWire } from '../units';
import ui from '../ui/ui.module.css';
import { unverifiableWhy } from '../ui/verification';
import { messageOf } from './api';
import { Dialog } from './parts';
import {
  historyFacts,
  phaseText,
  setSpeed,
  shortId,
  stopRun,
  timeLeft,
  verificationText,
  type Live,
  type Run,
} from './venue';
import { Facts, NoRun, VenueHead, Waiting, WithVenue } from './venueParts';
import styles from './Admin.module.css';

/** What the service takes (admin_venue.rs SPEEDS). */
const SPEEDS = ['0.5', '1', '2', '4'] as const;

const shown = (k: string) => formatSpeed(publishedFromWire(k));

export function RunControl({
  live,
  onError,
  onStop,
}: {
  live: Live;
  onError: (e: unknown) => boolean;
  /** Asks before it stops the run, with the button the focus goes back to. */
  onStop: (from: HTMLElement) => void;
}) {
  return (
    <>
      <VenueHead title="Run control" live={live} />
      <WithVenue live={live}>
        {(r) =>
          r.now.run === null ? (
            <NoRun of={r} />
          ) : (
            <Body run={r.now.run} at={r.at} onError={onError} onStop={onStop} />
          )
        }
      </WithVenue>
    </>
  );
}

function Body({
  run,
  at,
  onError,
  onStop,
}: {
  run: Run;
  at: number;
  onError: (e: unknown) => boolean;
  /** With the button that asked, for the focus to go back to. */
  onStop: (from: HTMLElement) => void;
}) {
  // The speed asked for, until the run says it.
  const [asked, setAsked] = useState<{
    readonly runId: string;
    readonly k: string;
    /** The speed shown then: once it is another, that is the answer. */
    readonly from: string | null;
  } | null>(null);
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState<string | null>(null);
  const on = run.phase === 'live';
  const now = run.k === undefined ? null : shown(run.k);
  // Answered, also when the speed comes back to that one later.
  if (asked !== null && (asked.runId !== run.runId || asked.from !== now)) setAsked(null);
  const waiting = asked?.k ?? null;
  const choose = async (k: string) => {
    if (busy || !on || shown(k) === now) return;
    setBusy(true);
    setFailed(null);
    try {
      await setSpeed(k);
      setAsked({ runId: run.runId, k, from: now });
    } catch (e) {
      if (!onError(e)) setFailed(messageOf(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <>
      <Waiting run={run} />
      <div className={styles.pair}>
        <section className={styles.panel}>
          <h2 className={`${ui.heading} ${styles.cardTitle}`}>Speed</h2>
          <div className={styles.note}>
            <div role="group" aria-label="Speed" className={ui.segment}>
              {SPEEDS.map((k) => (
                <button
                  key={k}
                  type="button"
                  className={ui.segmentTab}
                  aria-pressed={shown(k) === now}
                  disabled={!on}
                  aria-disabled={busy}
                  onClick={() => void choose(k)}
                >
                  {shown(k)}
                </button>
              ))}
            </div>
          </div>
          <div role="status">
            {waiting !== null && (
              <p className={`${ui.caption} ${ui.secondary} ${styles.flat}`}>
                {`Changing to ${shown(waiting)}…`}
              </p>
            )}
          </div>
          {failed !== null && (
            <p role="alert" className={`${ui.notice} ${ui.noticeError} ${styles.flat}`}>
              {`The speed did not change. ${failed}`}
            </p>
          )}
          <p className={`${ui.caption} ${ui.muted} ${styles.note}`}>
            How fast simulated time runs, for every connected account and actor, funding and
            expiries included. Later runs keep it, until you change it again.
          </p>
        </section>
        <section className={styles.panel}>
          <h2 className={`${ui.heading} ${styles.cardTitle}`}>Stop the run</h2>
          <p className={`${ui.caption} ${ui.muted} ${styles.note}`}>
            Ends the run now. Resting orders and triggers are cancelled; balances and positions
            stay. The next run opens by itself.
          </p>
          <div className={styles.note}>
            <button
              type="button"
              className={`${ui.button} ${ui.dangerButton}`}
              disabled={!on}
              onClick={(e) => {
                onStop(e.currentTarget);
              }}
            >
              Stop run…
            </button>
          </div>
        </section>
      </div>
      <section className={styles.panel}>
        <h2 className={`${ui.heading} ${styles.cardTitle}`}>This run</h2>
        <Facts
          rows={[
            ['Run id', run.runId],
            ['Phase', phaseText(run)],
            ['Time left', timeLeft(run, at) ?? '—'],
            ['Speed', now ?? '—'],
            ...(run.previous === undefined
              ? []
              : ([
                  ['Previous run', run.previous.runId],
                  [
                    'Its verification',
                    run.previous.reason === undefined
                      ? verificationText(run.previous.verification)
                      : `${verificationText(run.previous.verification)}: ${unverifiableWhy(run.previous.reason)}`,
                  ],
                ] as const)),
            ...historyFacts(run),
          ]}
        />
      </section>
    </>
  );
}

/** Asks before the run ends for everyone. */
export function StopDialog({
  run,
  ended,
  openerRef,
  onClose,
  onError,
}: {
  /** The run it was opened for. */
  run: Run;
  /** That run is no longer the one under way. */
  ended: boolean;
  openerRef: RefObject<HTMLElement | null>;
  onClose: () => void;
  onError: (e: unknown) => boolean;
}) {
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState<string | null>(null);
  const stop = async () => {
    if (busy || ended) return;
    setBusy(true);
    setFailed(null);
    try {
      await stopRun(run.runId);
      onClose();
    } catch (e) {
      setBusy(false);
      if (!onError(e)) setFailed(messageOf(e));
    }
  };
  return (
    <Dialog title={`Stop run ${shortId(run.runId)}?`} openerRef={openerRef} onClose={onClose}>
      <p className={`${ui.label} ${ui.secondary} ${styles.flat}`}>
        It ends now for everyone connected. Resting orders and triggers are cancelled; balances and
        positions stay. The next run opens by itself.
      </p>
      {(ended || failed !== null) && (
        <p role="alert" className={`${ui.notice} ${ui.noticeError} ${styles.flat}`}>
          {ended ? 'This run has already ended.' : `The run was not stopped. ${failed ?? ''}`}
        </p>
      )}
      <div className={`${ui.dialogActions} ${styles.actions}`}>
        <button
          type="button"
          data-first
          className={`${ui.button} ${ui.secondaryButton}`}
          onClick={onClose}
        >
          {ended ? 'Close' : 'Cancel'}
        </button>
        <button
          type="button"
          className={`${ui.button} ${ui.dangerButton}`}
          aria-disabled={busy || ended}
          data-shut={busy || ended || undefined}
          onClick={() => void stop()}
        >
          {busy ? 'Stopping…' : 'Stop run'}
        </button>
      </div>
    </Dialog>
  );
}
