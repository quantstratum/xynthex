// @vitest-environment jsdom
// QA N52: with the computer's clock five minutes ahead the run's countdown
// read 05:40 for 10:40, and half an hour ahead "ending…" the whole run.
import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { CLOCK_READ_MS, keepServerClock, noteServerDate, wallNow } from '../src/client/serverClock';
import { readStatus } from '../src/client/status';
import { RunStatePill } from '../src/ui/RunPill';

const SERVER = Date.UTC(2026, 11, 24, 9, 0, 0);

beforeEach(() => {
  vi.useFakeTimers({ toFake: ['Date'] });
});
afterEach(() => {
  cleanup();
  vi.setSystemTime(SERVER);
  noteServerDate(new Date(SERVER).toUTCString(), SERVER);
  vi.useRealTimers();
});

/** One read of the status at a computer whose clock is `offMs` from the server's. */
const readAt = async (offMs: number, date: string | null = new Date(SERVER).toUTCString()) => {
  vi.setSystemTime(SERVER + offMs);
  await readStatus(() =>
    Promise.resolve({
      ok: true,
      status: 200,
      json: () => Promise.resolve({ phase: 'live', runId: 'r', sealed: false }),
      headers: { get: (name) => (name === 'date' ? date : null) },
    }),
  );
};
const endWall = BigInt(SERVER + 640_000) * 1_000_000n;

describe('the countdown is on the server clock', () => {
  it.each([300_000, -600_000, 1_800_000, 86_400_000])(
    'a computer %i ms off counts what is left',
    async (off) => {
      await readAt(off);
      expect(Math.abs(wallNow() - SERVER)).toBeLessThanOrEqual(1_000);
      render(<RunStatePill phase="live" runId="r" endWall={endWall} />);
      expect(screen.getByLabelText('wall time left in the run').textContent).toMatch(
        /^10:(39|40)$/,
      );
    },
  );

  it('a clock within the error of the measure is left as it is', async () => {
    await readAt(1_500);
    expect(wallNow()).toBe(Date.now());
  });

  it('no Date header, or not one: the last correction stays', async () => {
    await readAt(300_000);
    const now = wallNow();
    await readAt(300_000, null);
    await readAt(300_000, 'soon');
    expect(wallNow()).toBe(now);
  });

  it('is read again while the page is in view, and when it comes back to it', () => {
    vi.useFakeTimers();
    const read = vi.fn();
    const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(false);
    const stop = keepServerClock(read);
    vi.advanceTimersByTime(CLOCK_READ_MS);
    expect(read).toHaveBeenCalledTimes(1);
    hidden.mockReturnValue(true);
    document.dispatchEvent(new Event('visibilitychange'));
    vi.advanceTimersByTime(CLOCK_READ_MS);
    expect(read).toHaveBeenCalledTimes(1);
    hidden.mockReturnValue(false);
    document.dispatchEvent(new Event('visibilitychange'));
    expect(read).toHaveBeenCalledTimes(2);
    stop();
    vi.advanceTimersByTime(CLOCK_READ_MS);
    expect(read).toHaveBeenCalledTimes(2);
    hidden.mockRestore();
  });

  it('a clock set right meanwhile is taken at the next read', async () => {
    await readAt(300_000);
    await readAt(0);
    expect(wallNow()).toBe(Date.now());
  });
});
