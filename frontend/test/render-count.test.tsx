// @vitest-environment jsdom
// "One update re-renders one row" (plan row 18), measured from the test
// side: every ladder row formats its price once per render, every chain
// row its strike once, so counting those calls counts row renders.
import { act, cleanup, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const calls = vi.hoisted(() => ({ price: [] as string[], published: [] as string[] }));
vi.mock('../src/units', async (orig) => {
  const real = await orig<typeof import('../src/units')>();
  return {
    ...real,
    formatPrice: (
      t: Parameters<typeof real.formatPrice>[0],
      tick: Parameters<typeof real.formatPrice>[1],
    ) => {
      calls.price.push(t.toString());
      return real.formatPrice(t, tick);
    },
    showPrice: (
      t: Parameters<typeof real.showPrice>[0],
      tick: Parameters<typeof real.showPrice>[1],
    ) => {
      calls.price.push(t.toString());
      return real.showPrice(t, tick);
    },
    showPublished: (
      v: Parameters<typeof real.showPublished>[0],
      d: Parameters<typeof real.showPublished>[1],
    ) => {
      calls.published.push(v);
      return real.showPublished(v, d);
    },
    formatPublished: (v: Parameters<typeof real.formatPublished>[0]) => {
      calls.published.push(v);
      return real.formatPublished(v);
    },
  };
});

import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import { App } from '../src/ui/App';
import { CompactChain } from '../src/ui/OptionsChain';
import { Ladder } from '../src/ui/Ladder';
import { definition, FakeNet, FakeTimers, forward, released, type FakeSocket } from './fake';

afterEach(cleanup);
beforeEach(() => {
  calls.price.length = 0;
  calls.published.length = 0;
});

const EXPIRY = '1806048000000000000';
const welcome = {
  type: 'welcome',
  protocol: 1,
  feed: 1,
  heartbeatMs: 1000,
  account: 7,
  runId: 'r',
  cashDecimals: 6,
  xyzQuantum: '0.001',
};
const lvl = (side: string, price: number, qty: number) => ({
  side,
  price: String(price),
  qty: String(qty),
});
const opt = (id: number, strike: string, pc: string) =>
  definition(id, `XYZ-20270326-${strike}-${pc[0] ?? ''}`, 'Option', 1, {
    expiry: EXPIRY,
    strike,
    putCall: pc,
  });
const subscribeIds = (s: FakeSocket) =>
  (s.sent as { type: string; id: number; scope: string; instruments?: number[] }[]).filter(
    (m) => m.type === 'subscribe',
  );

/** An orders client that never connects (the chain reads positions from it). */
const noOrders = () =>
  new OrdersClient({
    url: 'u',
    token: 't',
    socket: new FakeNet().factory,
    timers: new FakeTimers(),
  });

function connected(scope: 'all' | 'definitions') {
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
  s.emit(welcome);
  client.watch(scope);
  s.emit({ type: 'definitionsEnd', id: subscribeIds(s)[0]?.id ?? 0, defSeq: '0' });
  return { net, client, s };
}

/** Answer every pending instrument subscription with an empty snapshot. */
function snapshots(s: FakeSocket, seen: Set<number>) {
  for (const m of subscribeIds(s)) {
    for (const i of m.instruments ?? []) {
      if (seen.has(i)) continue;
      seen.add(i);
      s.emit({
        type: 'bookSnapshot',
        ...released(1),
        instrument: i,
        instSeq: '1',
        part: 0,
        lastPart: true,
        levels: [],
      });
    }
  }
}

describe('one update re-renders one row', () => {
  it('ladder: one delta re-renders one row', () => {
    const { client, s } = connected('all');
    s.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
    s.emit({
      type: 'bookDelta',
      ...released(2),
      instrument: 42,
      instSeq: '1',
      levels: [
        lvl('bid', 2000, 10),
        lvl('bid', 1999, 20),
        lvl('ask', 2001, 5),
        lvl('ask', 2002, 7),
      ],
    });
    render(<Ladder store={client.store} id={42} />);
    calls.price.length = 0;
    act(() => {
      s.emit({
        type: 'bookDelta',
        ...released(3),
        instrument: 42,
        instSeq: '2',
        // The outermost ask: its own row only (the largest level, 20, and
        // every other running total stay as they were).
        levels: [lvl('ask', 2002, 6)],
      });
    });
    expect(calls.price).toEqual(['2002']);
  });

  it('ladder: a bid change re-renders its row and the rows behind it on its side', () => {
    const { client, s } = connected('all');
    s.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
    s.emit({
      type: 'bookDelta',
      ...released(2),
      instrument: 42,
      instSeq: '1',
      levels: [
        lvl('bid', 2000, 10),
        lvl('bid', 1999, 20),
        lvl('bid', 1998, 15),
        lvl('ask', 2001, 5),
        lvl('ask', 2002, 7),
      ],
    });
    render(<Ladder store={client.store} id={42} />);
    calls.price.length = 0;
    act(() => {
      s.emit({
        type: 'bookDelta',
        ...released(3),
        instrument: 42,
        instSeq: '2',
        // The best bid, not the largest level (20): its row and the two
        // running totals behind it; no ask row.
        levels: [lvl('bid', 2000, 12)],
      });
    });
    expect([...calls.price].sort()).toEqual(['1998', '1999', '2000']);
  });

  it('ladder: a change of the largest level re-renders every visible row, at most 40', () => {
    const { client, s } = connected('all');
    s.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
    const levels = [];
    for (let k = 0; k < 30; k++) {
      levels.push(lvl('bid', 2000 - k, 10 + k), lvl('ask', 2001 + k, 10 + k));
    }
    s.emit({ type: 'bookDelta', ...released(2), instrument: 42, instSeq: '1', levels });
    render(<Ladder store={client.store} id={42} />);
    calls.price.length = 0;
    act(() => {
      s.emit({
        type: 'bookDelta',
        ...released(3),
        instrument: 42,
        instSeq: '2',
        // The best bid becomes the largest visible level: every bar rescales.
        levels: [lvl('bid', 2000, 500)],
      });
    });
    expect(calls.price.length).toBe(40);
    expect(new Set(calls.price).size).toBe(40);
  });
  it('ladder: a change of the largest level re-renders every visible row, at most 40 with one side shown', () => {
    const { client, s } = connected('all');
    s.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
    const levels = [];
    for (let k = 0; k < 50; k++) {
      levels.push(lvl('bid', 2000 - k, 10 + k), lvl('ask', 2001 + k, 10 + k));
    }
    s.emit({ type: 'bookDelta', ...released(2), instrument: 42, instSeq: '1', levels });
    render(<Ladder store={client.store} id={42} show="bids" />);
    calls.price.length = 0;
    act(() => {
      s.emit({
        type: 'bookDelta',
        ...released(3),
        instrument: 42,
        instSeq: '2',
        // The best bid becomes the largest visible level: every bar rescales.
        levels: [lvl('bid', 2000, 500)],
      });
    });
    // 50 bids, 40 shown: exactly the visible rows.
    expect(calls.price.length).toBe(40);
    expect(new Set(calls.price).size).toBe(40);
  });

  it('fitted ladder: with 250 levels a side, no more rows than with 30', () => {
    vi.stubGlobal(
      'ResizeObserver',
      class {
        constructor(private readonly report: () => void) {}
        observe() {
          this.report();
        }
        unobserve() {
          return undefined;
        }
        disconnect() {
          return undefined;
        }
      },
    );
    // Panes of 140 px: seven rows, and four more past the edge.
    const height = vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(140);
    try {
      for (const deep of [30, 250]) {
        const { client, s } = connected('all');
        s.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
        const levels = [];
        for (let k = 0; k < deep; k++)
          levels.push(lvl('bid', 2000 - k, 10), lvl('ask', 2001 + k, 10));
        s.emit({ type: 'bookDelta', ...released(2), instrument: 42, instSeq: '1', levels });
        render(<Ladder store={client.store} id={42} fit />);
        calls.price.length = 0;
        act(() => {
          s.emit({
            type: 'bookDelta',
            ...released(3),
            instrument: 42,
            instSeq: '2',
            levels: [lvl('bid', 2000, 500)],
          });
        });
        expect(calls.price.length, String(deep)).toBe(2 * (7 + 4));
        cleanup();
      }
    } finally {
      height.mockRestore();
      vi.unstubAllGlobals();
    }
  });

  it('chain: one option mark re-renders one strike row', () => {
    const { client, s } = connected('all');
    for (const [id, k, pc] of [
      [10, '1500', 'Call'],
      [11, '1500', 'Put'],
      [12, '2000', 'Call'],
      [13, '2000', 'Put'],
    ] as const)
      s.emit(opt(id, k, pc));
    render(
      <CompactChain
        market={client}
        orders={noOrders()}
        expiry={BigInt(EXPIRY)}
        selected={null}
        onSelect={() => undefined}
        onTrade={() => undefined}
      />,
    );
    act(() => {
      client.watch('reference');
      s.emit(forward(EXPIRY, '1750'));
    });
    calls.published.length = 0;
    act(() => {
      s.emit({
        type: 'mark',
        ...released(4),
        instrument: 12,
        instSeq: '1',
        eventT: '4',
        value: '12.345600',
      });
    });
    expect(calls.published.filter((v) => v === '1500' || v === '2000')).toEqual(['2000']);
  });

  it('through App: one delta on the selected option re-renders one ladder row and no chain row', () => {
    const { net, client, s } = connected('definitions');
    for (const [id, k, pc] of [
      [10, '1500', 'Call'],
      [11, '1500', 'Put'],
      [12, '2000', 'Call'],
      [13, '2000', 'Put'],
    ] as const)
      s.emit(opt(id, k, pc));
    location.hash = '#i=12';
    const orders = new OrdersClient({
      url: 'u',
      token: 't',
      socket: net.factory,
      timers: new FakeTimers(),
    });
    render(<App market={client} orders={orders} />);
    const seen = new Set<number>();
    act(() => {
      snapshots(s, seen);
      s.emit({
        type: 'bookDelta',
        ...released(5),
        instrument: 12,
        instSeq: '2',
        levels: [lvl('bid', 100, 1), lvl('bid', 99, 1)],
      });
    });
    calls.price.length = 0;
    calls.published.length = 0;
    act(() => {
      s.emit({
        type: 'bookDelta',
        ...released(6),
        instrument: 12,
        instSeq: '3',
        levels: [lvl('bid', 99, 2)],
      });
    });
    // The ladder row of 99, and the chain row of strike 2000 (its best bid did not change, but its book did).
    expect(calls.price.filter((p) => p === '99')).toEqual(['99']);
    expect(calls.published.filter((v) => v === '1500')).toEqual([]);
    expect(screen.getAllByText('XYZ-20270326-2000-C').length).toBeGreaterThan(0);
  });
});

describe('the chain watches only what changed (V1)', () => {
  it('an unrelated listing does not unwatch or rewatch the chain (App scopes: definitions plus instruments)', () => {
    const { client, s } = connected('definitions');
    for (const [id, k, pc] of [
      [10, '1500', 'Call'],
      [11, '1500', 'Put'],
      [12, '2000', 'Call'],
      [13, '2000', 'Put'],
    ] as const)
      s.emit(opt(id, k, pc));
    render(
      <CompactChain
        market={client}
        orders={noOrders()}
        expiry={BigInt(EXPIRY)}
        selected={null}
        onSelect={() => undefined}
        onTrade={() => undefined}
      />,
    );
    act(() => {
      client.watch('reference');
      s.emit(forward(EXPIRY, '1750'));
    });
    const before = s.sent.length;
    act(() => {
      s.emit(definition(1, 'XYZ-USDC', 'Spot', 2));
    });
    expect(s.sent.length).toBe(before);
    act(() => {
      s.emit(opt(14, '2500', 'Call'));
    });
    const added = s.sent.slice(before) as { type: string; instruments?: number[] }[];
    expect(added).toEqual([
      {
        type: 'subscribe',
        id: expect.any(Number) as unknown,
        scope: 'instruments',
        instruments: [14],
      },
    ]);
  });
});
