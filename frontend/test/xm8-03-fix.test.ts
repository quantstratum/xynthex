import { describe, expect, it, vi } from 'vitest';
import { nextPollDelay, readStatus } from '../src/client/status';
import { runPhase, type RunInput } from '../src/store/run';
import { thinned } from '../src/store/account';
import { paneHeights } from '../src/ui/chart/CandleChart';
import { fillsFileName, startCountdown } from '../src/ui/RunStates';

const reply = (status: number, body: unknown) => () =>
  Promise.resolve({ ok: status < 300, status, json: () => Promise.resolve(body) } as Response);

describe('the public status polling', () => {
  it('backs off on failures, resets on success and stops on fatal', () => {
    expect(nextPollDelay(null, { kind: 'retry' })).toBe(2_000);
    expect(nextPollDelay(2_000, { kind: 'retry' })).toBe(4_000);
    expect(nextPollDelay(16_000, { kind: 'retry' })).toBe(30_000);
    expect(
      nextPollDelay(30_000, { kind: 'ok', status: { phase: 'live', runId: 'r', sealed: false } }),
    ).toBe(2_000);
    expect(nextPollDelay(4_000, { kind: 'fatal' })).toBeNull();
  });

  it('a 4xx is fatal, a 5xx is a retry, a timeout is a retry', async () => {
    expect((await readStatus(reply(401, {}))).kind).toBe('fatal');
    expect((await readStatus(reply(503, {}))).kind).toBe('retry');
    // Only no endpoint or not allowed is final; a transient 4xx backs off.
    expect((await readStatus(reply(404, {}))).kind).toBe('fatal');
    expect((await readStatus(reply(403, {}))).kind).toBe('fatal');
    for (const code of [400, 408, 410, 429]) {
      expect((await readStatus(reply(code, {}))).kind).toBe('retry');
    }
    vi.useFakeTimers();
    const hung = readStatus(
      (_u, init) =>
        new Promise((_ok, fail) => {
          init.signal.addEventListener('abort', () => {
            fail(new Error('aborted'));
          });
        }),
      100,
    );
    await vi.advanceTimersByTimeAsync(150);
    expect((await hung).kind).toBe('retry');
    vi.useRealTimers();
  });

  it('a starting status without a wall start waits; with one it counts up', () => {
    expect(startCountdown({ phase: 'starting', runId: 'r', sealed: false }, 0)).toBe(
      'Waiting for the run to start',
    );
    const start = { phase: 'live' as const, runId: 'r', sealed: false, startWall: 1_000_000_000n };
    expect(startCountdown(start, 1_000 + 65_000)).toBe('Started 01:05 ago');
  });
});

describe('the review fixes', () => {
  it('runStatus sealing shows Sealing', () => {
    const base: RunInput = { welcomed: true, definitions: 'live', sealed: false, ended: false };
    expect(runPhase({ ...base, runPhase: 'sealing' })).toBe('sealing');
    expect(runPhase({ ...base, runPhase: 'ended' })).toBe('sealing');
  });

  it('the equity curve is thinned, keeping its ends', () => {
    expect(thinned([1, 2, 3, 4, 5, 6])).toEqual([1, 3, 5, 6]);
  });

  it('a short chart still gives each oscillator room', () => {
    const h = paneHeights(150, 2);
    expect(h.slice(1).every((x) => x > 0)).toBe(true);
    expect(h.reduce((a, b) => a + b, 0)).toBeCloseTo(paneHeights(150, 0)[0] ?? 0);
  });

  it('the export has a name before a welcome', () => {
    expect(fillsFileName('')).toBe('fills-provisional.csv');
    expect(fillsFileName('7f3a')).toBe('fills-7f3a-provisional.csv');
  });
});

describe('an unknown run phase is no information', () => {
  it('the public status and runStatus read an unknown phase as absent', async () => {
    const { decodeStatus } = await import('../src/client/status');
    expect(decodeStatus({ phase: 'paused', runId: 'r', sealed: false })?.phase).toBeNull();
    expect(decodeStatus({ phase: 'live', runId: 'r', sealed: false })?.phase).toBe('live');
    const base: RunInput = { welcomed: true, definitions: 'live', sealed: false, ended: false };
    expect(runPhase({ ...base, runPhase: undefined, publicPhase: null })).toBe(
      runPhase({ ...base }),
    );
  });

  it('the market store drops an unknown runStatus phase', async () => {
    const { MarketClient } = await import('../src/client/market');
    const { FakeNet, FakeTimers } = await import('./fake');
    const net = new FakeNet();
    const c = new MarketClient({
      url: 'u',
      token: 't',
      socket: net.factory,
      timers: new FakeTimers(),
    });
    c.start();
    const s = net.last();
    s.open();
    s.emit({
      type: 'welcome',
      protocol: 1,
      feed: 1,
      heartbeatMs: 0,
      account: 7,
      runId: 'r',
      cashDecimals: 6,
      xyzQuantum: '0.001',
    });
    s.emit({
      type: 'runStatus',
      k: '1',
      lagNs: '0',
      lateCount: '0',
      sealed: false,
      phase: 'paused',
    });
    expect(c.store.runStatus()).not.toBeNull();
    expect(c.store.runStatus()?.phase).toBeUndefined();
  });
});
