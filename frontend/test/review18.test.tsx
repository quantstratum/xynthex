// @vitest-environment jsdom
// The !98 review: V3 (values with their stream state), V4 and V5 (charts),
// V6 (a refused batch), V7 (put selection, expiry choice, no duplicate point).
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { MarketClient } from '../src/client/market';
import { SERIES_KEPT } from '../src/store/market';
import { OrdersClient } from '../src/client/orders';
import { CompactChain } from '../src/ui/OptionsChain';
import { Charts } from '../src/ui/Charts';
import { appendSeries, axisLabel, SeriesChart, toSeries } from '../src/ui/chart/SeriesChart';
import { Reference } from '../src/ui/Reference';
import { definition, FakeNet, FakeTimers, forward, released, type FakeSocket } from './fake';

afterEach(cleanup);

const E1 = '1806048000000000000';
const E2 = '1808640000000000000';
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
const subs = (s: FakeSocket) =>
  (s.sent as { type: string; id: number; scope: string; instruments?: number[] }[]).filter(
    (m) => m.type === 'subscribe',
  );

function connected() {
  const net = new FakeNet();
  const timers = new FakeTimers();
  const client = new MarketClient({ url: 'u', token: 't', socket: net.factory, timers });
  client.start();
  const s = net.last();
  s.open();
  s.emit(welcome);
  client.watch('definitions');
  client.watch('reference');
  s.emit({ type: 'definitionsEnd', id: subs(s)[0]?.id ?? 0, defSeq: '0' });
  return { net, timers, client, s };
}

describe('V3: values with their stream state', () => {
  it('the reference panel shows the state, not stale values, when not live', () => {
    const { client, s } = connected();
    s.emit({
      type: 'refSnapshot',
      ...released(1),
      refSeq: '1',
      index: { eventT: '1', value: '1500.100000', stale: false },
      forwards: [],
      fixings: [],
    });
    render(<Reference store={client.store} id={null} />);
    expect(screen.getByText('1500.100000')).toBeTruthy();
    act(() => {
      s.drop();
    });
    expect(screen.queryByText('1500.100000')).toBeNull();
    expect(screen.getAllByText('disconnected').length).toBeGreaterThan(0);
  });
});

describe('V3: the chain beside an option shows the stream state and the status', () => {
  it('a strike that is not live says so, with no price to click; a status shows beside the mark', () => {
    const { client, s } = connected();
    s.emit(
      definition(10, 'XYZ-20270326-1500-C', 'Option', 1, {
        expiry: E1,
        strike: '1500',
        putCall: 'Call',
        status: 'Halted',
      }),
    );
    s.emit(forward(E1, '1500'));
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
        expiry={BigInt(E1)}
        selected={null}
        onSelect={() => undefined}
        onTrade={() => undefined}
      />,
    );
    expect(screen.getByText('syncing')).toBeTruthy();
    expect(screen.queryByLabelText(/^buy XYZ-20270326-1500-C/)).toBeNull();
    act(() => {
      s.emit({
        type: 'bookSnapshot',
        ...released(2),
        instrument: 10,
        instSeq: '1',
        part: 0,
        lastPart: true,
        levels: [{ side: 'ask', price: '100', qty: '1' }],
      });
    });
    expect(screen.queryByText('syncing')).toBeNull();
    expect(screen.getByText(/Halted/)).toBeTruthy();
    // Halted: the ask is shown, not offered.
    expect(screen.queryByLabelText(/^buy XYZ-20270326-1500-C/)).toBeNull();
  });
});

describe('V7: chain choices', () => {
  it('a put can be chosen, and the user picks the expiry', () => {
    const { client, s } = connected();
    s.emit(
      definition(10, 'XYZ-20270326-1500-C', 'Option', 1, {
        expiry: E1,
        strike: '1500',
        putCall: 'Call',
      }),
    );
    s.emit(
      definition(11, 'XYZ-20270326-1500-P', 'Option', 1, {
        expiry: E1,
        strike: '1500',
        putCall: 'Put',
      }),
    );
    s.emit(
      definition(20, 'XYZ-20270425-1600-C', 'Option', 1, {
        expiry: E2,
        strike: '1600',
        putCall: 'Call',
      }),
    );
    s.emit(forward(E1, '1500', [[E2, '1600']]));
    let picked = 0;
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
        expiry={BigInt(E1)}
        selected={null}
        onSelect={(id) => (picked = id)}
        onTrade={() => undefined}
      />,
    );
    // Live books first: a side that is not live offers nothing to pick.
    act(() => {
      for (const id of [10, 11])
        s.emit({
          type: 'bookSnapshot',
          ...released(2),
          instrument: id,
          instSeq: '1',
          part: 0,
          lastPart: true,
          levels: [],
        });
    });
    fireEvent.click(screen.getByLabelText(/^select XYZ-20270326-1500-P/));
    expect(picked).toBe(11);
    // The expiry strip of the chain screen, not a native select.
    const strip = screen.getByRole('group', { name: 'expiry' });
    const later = [...strip.querySelectorAll('button')].at(-1);
    if (later === undefined) throw new Error('no expiry button');
    fireEvent.click(later);
    expect(screen.getByText('1,600')).toBeTruthy();
  });

  it('a reference resubscription adds no duplicate index point', () => {
    const { client, s } = connected();
    const snap = {
      type: 'refSnapshot',
      ...released(1),
      refSeq: '1',
      index: { eventT: '5', value: '1.0', stale: false },
      forwards: [],
      fixings: [],
    };
    s.emit(snap);
    s.emit({
      type: 'indexValue',
      ...released(2),
      refSeq: '3',
      eventT: '6',
      value: '2.0',
      stale: false,
    }); // gap: resubscribe
    s.emit({ ...snap, refSeq: '3' });
    expect(client.store.indexHistory().map((p) => p.t)).toEqual([5n]);
  });
});

describe('V6: a refused batch is retried one by one', () => {
  it('one unknown id does not put the whole chain in error', () => {
    const { net, timers, client, s } = connected();
    client.watchInstrument(10);
    client.watchInstrument(11);
    s.drop();
    timers.advance(30_000);
    const t = net.last();
    t.open();
    t.emit(welcome);
    const batch = subs(t).find(
      (m) => m.scope === 'instruments' && (m.instruments?.length ?? 0) > 1,
    );
    expect(batch?.instruments).toEqual([10, 11]);
    t.emit({ type: 'error', reason: 'UnknownInstrument', id: batch?.id });
    const singles = subs(t).filter((m) => m.scope === 'instruments' && m.instruments?.length === 1);
    expect(singles.map((m) => m.instruments?.[0])).toEqual([10, 11]);
    t.emit({ type: 'error', reason: 'UnknownInstrument', id: singles[1]?.id });
    expect(client.store.instrumentState(10)).toBe('syncing');
    expect(client.store.instrumentState(11)).toBe('error');
  });

  it('with the instrument named, only it fails and the rest are retried together', () => {
    const { net, timers, client, s } = connected();
    for (const i of [10, 11, 12]) client.watchInstrument(i);
    s.drop();
    timers.advance(30_000);
    const t = net.last();
    t.open();
    t.emit(welcome);
    const batch = subs(t).find((m) => (m.instruments?.length ?? 0) > 1);
    t.emit({ type: 'error', reason: 'UnknownInstrument', id: batch?.id, instrument: 11 });
    expect(client.store.instrumentState(11)).toBe('error');
    expect(subs(t).at(-1)?.instruments).toEqual([10, 12]);
  });
});

describe('V4, V5: charts', () => {
  it('toSeries and appendSeries: geometry only, appended, bounded', () => {
    const p = (t: bigint, v: string) => ({ t, value: v as never });
    expect(toSeries([p(2_000_000_000n, '1.5')])).toEqual([[2], [1.5]]);
    const data: [number[], number[]] = [[], []];
    let last = appendSeries(data, null, [p(1_000_000_000n, '1'), p(2_000_000_000n, '2')]);
    last = appendSeries(data, last, [
      p(1_000_000_000n, '1'),
      p(2_000_000_000n, '2'),
      p(3_000_000_000n, '3'),
    ]);
    expect(data).toEqual([
      [1, 2, 3],
      [1, 2, 3],
    ]);
    const many = Array.from({ length: SERIES_KEPT + 5 }, (_, i) =>
      p(BigInt(i + 10) * 1_000_000_000n, '1'),
    );
    appendSeries(data, last, many);
    expect(data[0].length).toBe(SERIES_KEPT);
  });

  it('axis labels are simulated UTC time through units.ts', () => {
    expect(axisLabel(1_806_048_000)).toBe('08:00:00');
  });

  it('SeriesChart and Charts render the published value with its UTC time, without a canvas', () => {
    render(
      <SeriesChart
        title="Index"
        points={[{ t: 1_806_048_000_000_000_000n, value: '1500.100000' as never }]}
        version={1}
      />,
    );
    expect(screen.getByText('Index: 1500.100000 at 2027-03-26 08:00:00.000 UTC')).toBeTruthy();
    cleanup();
    const { client } = connected();
    render(<Charts store={client.store} id={null} />);
    expect(screen.getByText('Index: none yet')).toBeTruthy();
  });
});
