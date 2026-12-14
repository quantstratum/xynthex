import { decodeStatus, fetchStatus } from '../src/client/status';
import { runPhase, shownPhase, STARTING_MIN_MS } from '../src/store/run';
import { startCountdown } from '../src/ui/RunStates';
import { act } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import { FakeNet, FakeTimers, released } from './fake';

const welcome = (runId: string) => ({
  type: 'welcome',
  protocol: 1,
  feed: 1,
  heartbeatMs: 0,
  account: 7,
  runId,
  cashDecimals: 6,
  xyzQuantum: '0.001',
});

function clients() {
  const net = new FakeNet();
  const timers = new FakeTimers();
  const options = { url: 'u', token: 't', socket: net.factory, timers };
  const market = new MarketClient(options);
  const orders = new OrdersClient(options);
  market.onNewRun((id) => {
    orders.newRun(id);
  });
  market.start();
  const ms = net.last();
  orders.start();
  const os = net.last();
  return { net, timers, market, orders, ms, os };
}

describe('a new run seen on the market stream', () => {
  it('ends the orders side ended state at once, and says it is reconnecting', () => {
    const { net, timers, market, orders, ms, os } = clients();
    ms.open();
    ms.emit(welcome('run-a'));
    os.open();
    os.emit(welcome('run-a'));
    act(() => {
      ms.emit({ type: 'runEnded', ...released(5) });
      os.emit({ type: 'runEnded', feedSeq: '5' });
    });
    expect(orders.account.runEnded()).toBe(true);
    // The market stream is welcomed into the next run before the orders stream.
    // The gateway restarts: the market stream reconnects first.
    const before = net.sockets.length;
    act(() => {
      ms.drop();
      timers.advance(60_000);
    });
    const next = net.sockets[before];
    if (next === undefined) throw new Error('no reconnect');
    act(() => {
      next.open();
      next.emit(welcome('run-b'));
    });
    expect(market.welcomeMessage()?.runId).toBe('run-b');
    expect(orders.account.runEnded()).toBe(false);
    expect(orders.account.awaitingRun()).toBe(true);
    // Its own welcome ends the wait.
    act(() => {
      os.drop();
      timers.advance(60_000);
    });
    const ordersNext = net.last();
    act(() => {
      ordersNext.open();
      ordersNext.emit(welcome('run-b'));
    });
    expect(orders.account.awaitingRun()).toBe(false);
    expect(orders.account.runEnded()).toBe(false);
  });

  it('the same run again changes nothing', () => {
    const { orders, ms, os } = clients();
    ms.open();
    ms.emit(welcome('run-a'));
    os.open();
    os.emit(welcome('run-a'));
    orders.newRun('run-a');
    expect(orders.account.awaitingRun()).toBe(false);
  });
});

describe('the next run starting', () => {
  const base = { welcomed: true, definitions: 'live' as const, sealed: null, ended: true };

  it('an ended run shows Starting once the public status says the next one starts', () => {
    expect(runPhase(base)).toBe('sealing');
    expect(runPhase({ ...base, publicPhase: 'starting' })).toBe('starting');
    expect(runPhase({ ...base, publicPhase: 'sealing' })).toBe('sealing');
    expect(runPhase({ ...base, ended: false, runPhase: 'starting' })).toBe('starting');
  });

  it('Starting is held on the pill for a minimum time, never longer', () => {
    expect(shownPhase('live', 1_000, 1_000 + STARTING_MIN_MS - 1)).toBe('starting');
    expect(shownPhase('live', 1_000, 1_000 + STARTING_MIN_MS)).toBe('live');
    expect(shownPhase('live', null, 5)).toBe('live');
    expect(shownPhase('sealing', 1_000, 1_001)).toBe('sealing');
  });

  it('decodes the public status with the WS decoder; starting has no start time yet', async () => {
    // What the gateway answers while starting: no wall times yet.
    const starting = decodeStatus({ phase: 'starting', runId: 'b', sealed: false, k: '1' });
    expect(starting).toEqual({ phase: 'starting', runId: 'b', sealed: false, k: '1' });
    expect(startCountdown(starting, 65_000)).toBe('Waiting for the run to start');
    // Once live: every run field, as runStatus has them.
    const live = decodeStatus({
      phase: 'live',
      runId: 'b',
      sealed: false,
      k: '1',
      t: '1799053260000000000',
      startT: '1799053200000000000',
      endT: '1799054400000000000',
      startWall: '90000000000',
      endWall: '1290000000000',
    });
    expect(live).toEqual({
      phase: 'live',
      runId: 'b',
      sealed: false,
      k: '1',
      t: 1_799_053_260_000_000_000n,
      startT: 1_799_053_200_000_000_000n,
      endT: 1_799_054_400_000_000_000n,
      startWall: 90_000_000_000n,
      endWall: 1_290_000_000_000n,
    });
    expect(startCountdown(live, 95_000)).toBe('Started 00:05 ago');
    expect(decodeStatus({ phase: 'live', startWall: 7 })).toBeNull();
    expect(decodeStatus({ phase: 7 })).toBeNull();
    expect(startCountdown(null, 0)).toBe('Waiting for the run to start');
    const got = await fetchStatus(() =>
      Promise.resolve({ ok: true, status: 200, json: () => Promise.resolve({ phase: 'live' }) }),
    );
    expect(got?.phase).toBe('live');
    expect(await fetchStatus(() => Promise.reject(new Error('down')))).toBeNull();
  });
});
