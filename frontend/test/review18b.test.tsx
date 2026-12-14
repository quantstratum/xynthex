// @vitest-environment jsdom
// The !98 re-check: N1 (the chart rebuilds after a reset to another run),
// N2 (an unsolicited snapshot leaves live at once), N3 (reset clears the
// remembered states), N4 (stable chain rows), N5 (sub-second labels).
import { act, cleanup, render } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const plots = vi.hoisted(() => ({ data: [] as [number[], number[]][] }));
vi.mock('uplot', () => ({
  default: class {
    setData(d: [number[], number[]]) {
      plots.data.push([[...d[0]], [...d[1]]]);
    }
    setSize() {}
    destroy() {}
  },
}));

import { MarketClient } from '../src/client/market';
import type { Point } from '../src/store/market';
import { axisLabels, breaks, SeriesChart } from '../src/ui/chart/SeriesChart';
import { definition, FakeNet, FakeTimers, forward, released } from './fake';

afterEach(cleanup);
let restore: (() => void) | null = null;
beforeEach(() => {
  plots.data.length = 0;
  const proto = HTMLCanvasElement.prototype;
  const original = Object.getOwnPropertyDescriptor(proto, 'getContext');
  proto.getContext = (() => ({})) as unknown as HTMLCanvasElement['getContext'];
  restore = () => {
    if (original) Object.defineProperty(proto, 'getContext', original);
  };
});
afterEach(() => restore?.());

const p = (s: number, v: string): Point => ({ t: BigInt(s) * 1_000_000_000n, value: v as never });

describe('N1: the chart follows a reset of its series', () => {
  it('a series that does not continue is rebuilt, not appended to', () => {
    const points: Point[] = [p(100, '1'), p(200, '2')];
    const { rerender } = render(<SeriesChart title="Index" points={points} version={1} />);
    expect(plots.data.at(-1)?.[0]).toEqual([100, 200]);
    // Another run: the store's buffer is reset and starts at 5 s.
    const next: Point[] = [p(5, '3'), p(6, '4')];
    rerender(<SeriesChart title="Index" points={next} version={2} />);
    expect(plots.data.at(-1)?.[0]).toEqual([5, 6]);
    expect(breaks(next, 100n * 1_000_000_000n, 200n * 1_000_000_000n)).toBe(true);
    // A continuing series only appends.
    next.push(p(7, '5'));
    rerender(<SeriesChart title="Index" points={next} version={3} />);
    expect(plots.data.at(-1)?.[0]).toEqual([5, 6, 7]);
  });
});

const welcome = (runId: string) => ({
  type: 'welcome',
  protocol: 1,
  feed: 1,
  heartbeatMs: 1000,
  account: 7,
  runId,
  cashDecimals: 6,
  xyzQuantum: '0.001',
});

describe('N2, N3: states', () => {
  it('an unsolicited snapshot on a live instrument notifies at once', () => {
    const net = new FakeNet();
    const client = new MarketClient({
      url: 'u',
      token: 't',
      socket: net.factory,
      timers: new FakeTimers(),
    });
    client.start();
    const s = net.last();
    s.open();
    s.emit(welcome('r'));
    client.watchInstrument(42);
    s.emit({
      type: 'bookSnapshot',
      ...released(1),
      instrument: 42,
      instSeq: '1',
      part: 0,
      lastPart: true,
      levels: [],
    });
    let seen = 0;
    client.store.subscribe('state:42', () => seen++);
    s.emit({
      type: 'bookSnapshot',
      ...released(2),
      instrument: 42,
      instSeq: '5',
      part: 0,
      lastPart: false,
      levels: [],
    });
    expect(client.store.instrumentState(42)).toBe('syncing');
    expect(seen).toBe(1);
  });

  it('a reset to another run notifies the remembered states (scope all)', () => {
    const net = new FakeNet();
    const timers = new FakeTimers();
    const client = new MarketClient({ url: 'u', token: 't', socket: net.factory, timers });
    client.start();
    net.last().open();
    net.last().emit(welcome('r'));
    client.watch('all');
    const sub = net.last().sent[1] as { id: number };
    net.last().emit({ type: 'definitionsEnd', id: sub.id, defSeq: '0' });
    net.last().emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
    expect(client.store.instrumentState(42)).toBe('live');
    net.last().drop();
    timers.advance(30_000);
    net.last().open();
    // Count only from the reconnect on, and record what a view would show.
    const shown: string[] = [];
    client.store.subscribe('state:42', () => shown.push(client.store.instrumentState(42)));
    net.last().emit(welcome('another'));
    expect(shown.length).toBeGreaterThan(0);
    expect(shown.at(-1)).toBe(client.store.instrumentState(42));
    expect(client.store.instrumentState(42)).not.toBe('live');
  });
});

describe('N4, N5', () => {
  it('labels show milliseconds when ticks are under a second apart', () => {
    expect(axisLabels([1_806_048_000, 1_806_048_000.25])).toEqual(['08:00:00.000', '08:00:00.250']);
    expect(axisLabels([1_806_048_000, 1_806_048_010])).toEqual(['08:00:00', '08:00:10']);
  });

  it('chain rows keep their identity on an unrelated listing', async () => {
    const { CompactChain } = await import('../src/ui/OptionsChain');
    const { OrdersClient } = await import('../src/client/orders');
    const net = new FakeNet();
    const client = new MarketClient({
      url: 'u',
      token: 't',
      socket: net.factory,
      timers: new FakeTimers(),
    });
    client.start();
    const s = net.last();
    s.open();
    s.emit(welcome('r'));
    client.watch('all');
    s.emit({ type: 'definitionsEnd', id: (s.sent[1] as { id: number }).id, defSeq: '0' });
    const E = '1806048000000000000';
    s.emit(
      definition(10, 'XYZ-20270326-1500-C', 'Option', 1, {
        expiry: E,
        strike: '1500',
        putCall: 'Call',
      }),
    );
    s.emit(
      definition(11, 'XYZ-20270326-2000-C', 'Option', 1, {
        expiry: E,
        strike: '2000',
        putCall: 'Call',
      }),
    );
    const calls: string[] = [];
    const units = await import('../src/units');
    const spy = vi.spyOn(units, 'showPublished');
    const orders = new OrdersClient({
      url: 'u',
      token: 't',
      socket: new FakeNet().factory,
      timers: new FakeTimers(),
    });
    render(
      <CompactChain
        market={client}
        orders={orders}
        expiry={BigInt(E)}
        selected={null}
        onSelect={() => undefined}
        onTrade={() => undefined}
      />,
    );
    act(() => {
      client.watch('reference');
      s.emit(forward(E, '1750'));
    });
    // The spy sees the rows render (else the check below would prove nothing).
    expect(spy.mock.calls.map((c) => String(c[0]))).toContain('1500');
    spy.mockClear();
    act(() => {
      s.emit(definition(1, 'XYZ-USDC', 'Spot', 1));
    });
    for (const c of spy.mock.calls) calls.push(String(c[0]));
    expect(calls.filter((v) => v === '1500' || v === '2000')).toEqual([]);
    spy.mockRestore();
  });
});
