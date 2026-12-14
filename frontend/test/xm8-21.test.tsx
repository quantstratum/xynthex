// @vitest-environment jsdom
// XM8-21: the previous run's verification in `runStatus` and the public
// status, its caption on the login card, and the banner on a mismatch.
import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { decodeStatus } from '../src/client/status';
import { decodeServer } from '../src/wire/decode';
import {
  PreviousRunNote,
  previousRunText,
  RunVerificationMark,
  verificationNote,
  waitingText,
} from '../src/ui/PreviousRun';

afterEach(cleanup);

const RUN = '7f3a0142-aaaa-bbbb-cccc-000000000000';

describe('the previous run on the wire', () => {
  it('runStatus carries it; an unknown state is kept as unknown', () => {
    const m = decodeServer(
      JSON.stringify({
        type: 'runStatus',
        k: '1',
        lagNs: '0',
        lateCount: '0',
        sealed: false,
        previous: { runId: RUN, verification: 'verified', outputHash: 'ab' },
      }),
    );
    expect(m.type === 'runStatus' && m.previous).toEqual({
      runId: RUN,
      verification: 'verified',
      outputHash: 'ab',
    });
    const n = decodeServer(
      JSON.stringify({
        type: 'runStatus',
        k: '1',
        lagNs: '0',
        lateCount: '0',
        sealed: false,
        previous: { runId: RUN, verification: 'later' },
      }),
    );
    expect(n.type === 'runStatus' && n.previous?.verification).toEqual({ unknown: 'later' });
  });

  it('the public status adds the mismatch count and why the run waits', () => {
    const s = decodeStatus({
      phase: 'starting',
      runId: 'r2',
      sealed: false,
      previous: { runId: RUN, verification: 'verifying' },
      verifyMismatch: 1,
      waitingFor: 'verification',
    });
    expect(s?.previous).toEqual({ runId: RUN, verification: 'verifying' });
    expect(s?.verifyMismatch).toBe(1);
    expect(s?.waitingFor).toBe('verification');
    // An older gateway: none of them.
    const old = decodeStatus({ phase: 'live', runId: 'r', sealed: false });
    expect(old?.previous).toBeUndefined();
  });
});

describe('what the client shows', () => {
  it('words each state', () => {
    expect(previousRunText({ runId: RUN, verification: 'verifying' })).toBe(
      'Run 7f3a·0142 verifying: its results are provisional',
    );
    expect(previousRunText({ runId: RUN, verification: 'verified' })).toBe(
      'Run 7f3a·0142 verified',
    );
    expect(previousRunText({ runId: RUN, verification: { unknown: 'x' } })).toBeNull();
  });

  it('an unverifiable run says why', () => {
    expect(previousRunText({ runId: RUN, verification: 'unverifiable', reason: 'build' })).toBe(
      'Run 7f3a·0142 could not be verified: it was recorded by another build; its results are not final',
    );
    expect(previousRunText({ runId: RUN, verification: 'unverifiable', reason: 'later' })).toBe(
      'Run 7f3a·0142 could not be verified: later; its results are not final',
    );
  });

  it('a mismatch or an unverifiable run is a mark on the run pill, not a caption nor a banner (QA 55)', () => {
    for (const previous of [
      { runId: RUN, verification: 'mismatch' },
      { runId: RUN, verification: 'unverifiable', reason: 'inputs' },
    ] as const) {
      const note = verificationNote(previous, undefined, undefined);
      render(
        <>
          <PreviousRunNote previous={previous} />
          {note !== null && <RunVerificationMark note={note} />}
        </>,
      );
      // No caption and no banner: the mark alone, named as its popover's title.
      expect(screen.queryByRole('status')).toBeNull();
      expect(document.body.textContent).toBe('');
      expect(screen.getByRole('button').getAttribute('aria-label')).toBe(note?.title);
      cleanup();
    }
    expect(verificationNote({ runId: RUN, verification: 'verified' }, 0, 0)).toBeNull();
  });

  it('names the run the next one waits for', () => {
    const s = decodeStatus({
      phase: 'starting',
      runId: 'r2',
      sealed: false,
      waitingFor: 'verification',
      waitingOn: RUN,
    });
    expect(waitingText(s?.waitingOn)).toBe('The next run starts once run 7f3a·0142 is verified.');
    expect(waitingText(undefined)).toMatch(/^The next run starts once a past run is verified/);
  });

  it('a failed earlier run is in the mark too, beside the previous one', () => {
    expect(verificationNote({ runId: RUN, verification: 'verified' }, 1, 2)?.title).toBe(
      '1 earlier run failed verification; 2 earlier runs could not be verified',
    );
    // The previous run is not counted twice.
    expect(verificationNote({ runId: RUN, verification: 'mismatch' }, 1, 0)?.title).toBe(
      'Run 7f3a·0142 failed verification',
    );
    expect(verificationNote(undefined, 0, 0)).toBeNull();
  });

  it('runStatus carries the counts of failed runs, and a bad count is no information', () => {
    const m = decodeServer(
      JSON.stringify({
        type: 'runStatus',
        k: '1',
        lagNs: '0',
        lateCount: '0',
        sealed: false,
        verifyMismatch: 1,
        verifyUnverifiable: -1,
      }),
    );
    expect(m).toMatchObject({ verifyMismatch: 1 });
    expect(m).not.toHaveProperty('verifyUnverifiable');
  });

  it('decodes the reason of an unverifiable run', () => {
    const s = decodeStatus({
      phase: 'live',
      runId: 'r',
      sealed: false,
      previous: { runId: RUN, verification: 'unverifiable', reason: 'build' },
    });
    expect(s?.previous).toEqual({ runId: RUN, verification: 'unverifiable', reason: 'build' });
  });
});
