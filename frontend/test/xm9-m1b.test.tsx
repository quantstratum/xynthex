// @vitest-environment jsdom
// XM9-M1b: the chart is keyed by symbol, so a new run that lists the same
// symbol keeps the mounted chart (its older pages come from the history
// store) instead of starting it over (docs/design/history-store.md 7).
import { act, cleanup, render, screen } from '@testing-library/react';
import { useEffect } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';

const mounts = vi.hoisted(() => ({ n: 0 }));
vi.mock('../src/ui/chart/CandleChart', () => ({
  CandleChart: ({ id }: { id: number }) => {
    useEffect(() => {
      mounts.n += 1;
    }, []);
    return <p>chart {id}</p>;
  },
}));

import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import { App } from '../src/ui/App';
import { CandleSeries, runBars, type Candle, type HistoryPage } from '../src/store/candles';
import type { Lots, Ticks } from '../src/units';
import { definition, FakeNet, FakeTimers } from './fake';

afterEach(cleanup);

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

describe('XM9-M1b: the chart across runs', () => {
  it('keeps the chart of a symbol the new run lists again', async () => {
    mounts.n = 0;
    const net = new FakeNet();
    const timers = new FakeTimers();
    const market = new MarketClient({ url: 'u', token: 't', socket: net.factory, timers });
    market.start();
    const s = net.last();
    s.open();
    s.emit(welcome('r1'));
    s.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
    location.hash = '#i=42';
    const orders = new OrdersClient({ url: 'u', token: 't', socket: net.factory, timers });
    render(<App market={market} orders={orders} />);
    await screen.findByText('chart 42');
    expect(mounts.n).toBe(1);
    // The next run, on the same socket, lists the same symbol.
    act(() => {
      s.emit(welcome('r2'));
      s.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
    });
    await screen.findByText('chart 42');
    expect(mounts.n).toBe(1);
  });
});

// m10: a history page that holds an earlier run's bars (from the store)
// keeps the change and the VWAP the run's own.
describe('XM9-M1b: the run figures over a page of two runs', () => {
  const S = 1_000_000_000n;
  const bar = (sec: bigint, open: bigint, volume: bigint): Candle => ({
    t: sec * S,
    open: open as Ticks,
    high: open as Ticks,
    low: open as Ticks,
    close: open as Ticks,
    volume: volume as Lots,
    pq: open * volume,
    trades: 1,
  });
  // Run 1's bars at 10 s and 11 s, the run's at 20 s and 21 s.
  const old = [bar(10n, 500n, 7n), bar(11n, 510n, 3n)];
  const own = [bar(20n, 100n, 2n), bar(21n, 110n, 1n)];
  const page = (bars: readonly Candle[], older: boolean): HistoryPage => ({
    bars,
    older,
    cut: 2n,
    viewSeq: 3n,
    runId: 'r2',
    sinceT: 20n * S + 5n,
    volume: 3n as Lots,
    pq: 100n * 2n + 110n,
  });

  it('opens the change at the run first bar, also after an older page', () => {
    const s = new CandleSeries();
    s.wantHistory(true);
    s.restart(1n);
    expect(s.mergeHistory(s.generation(), page([...old, ...own], false))).toBe('merged');
    expect(s.totals()?.first).toBe(100n);
    // A page of one bar, then an older one with the earlier run.
    const t = new CandleSeries();
    t.wantHistory(true);
    t.restart(1n);
    expect(t.mergeHistory(t.generation(), page(own, true))).toBe('merged');
    expect(t.prependHistory(t.generation(), page(old, false))).toBe(true);
    expect(t.bars()).toHaveLength(4);
    expect(t.totals()?.first).toBe(100n);
  });

  it('leaves the earlier run out of the run bars', () => {
    expect(runBars([...old, ...own], 20n * S + 5n)).toEqual(own);
    // The run's totals less its bars held: nothing before them.
    const held = runBars([...old, ...own], 20n * S + 5n);
    expect(held.reduce((a, b) => a + b.volume, 0n)).toBe(3n);
  });
});
