// @vitest-environment jsdom
// QA N161: when an order ends after its Modify, its row goes away with the
// focus: the focus goes on to the next row, or to the panel, never to the page.
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { OrdersClient } from '../src/client/orders';
import type { Instrument, MarketStore } from '../src/store/market';
import { publishedFromWire } from '../src/units';
import { OpenOrders } from '../src/ui/Trading';
import { FakeNet, FakeTimers, type FakeSocket } from './fake';

afterEach(cleanup);

const E = '1806048000000000000';
const instrument = {
  id: 42,
  symbol: 'XYZ-PERP',
  kind: 'Perpetual',
  tick: publishedFromWire('0.5'),
  lot: publishedFromWire('0.01'),
  contractSize: publishedFromWire('1'),
  minQty: 1n,
  maxQty: 1000n,
  expiry: 0n,
  strike: publishedFromWire('0'),
  putCall: 'None',
  status: 'Active',
} as unknown as Instrument;

/** A market store stand-in whose book, trades and mark a test can move, with keyed notifications. */
function fakeMarket() {
  const listeners = new Map<string, Set<() => void>>();
  const versions = new Map<string, number>();
  const state = {
    top: null as null | { bid: { price: bigint } | null; ask: { price: bigint } | null },
    trades: [] as { price: bigint }[],
    mark: null as null | string,
  };
  const store = {
    instrument: (id: number) => (id === 42 ? instrument : undefined),
    top: () => state.top,
    trades: () => state.trades,
    mark: () => (state.mark === null ? null : publishedFromWire(state.mark)),
    connectionState: () => 'open',
    indexValue: () => null,
    subscribe: (key: string, l: () => void) => {
      const set = listeners.get(key) ?? new Set();
      set.add(l);
      listeners.set(key, set);
      return () => set.delete(l);
    },
    version: (key: string) => versions.get(key) ?? 0,
  } as unknown as MarketStore;
  const bump = (key: string) => {
    versions.set(key, (versions.get(key) ?? 0) + 1);
    for (const l of listeners.get(key) ?? []) l();
  };
  return { store, state, bump };
}

const sent = (s: FakeSocket) => s.sent as { type: string; [k: string]: unknown }[];

function session() {
  const net = new FakeNet();
  const orders = new OrdersClient({
    url: 'u',
    token: 't',
    socket: net.factory,
    timers: new FakeTimers(),
  });
  orders.start();
  const s = net.last();
  s.open();
  s.emit({
    type: 'welcome',
    protocol: 1,
    feed: 1,
    heartbeatMs: 1000,
    account: 7,
    runId: 'r',
    cashDecimals: 6,
    xyzQuantum: '0.001',
  });
  orders.openSession('off');
  s.emit({
    type: 'sessionInfo',
    session: 3,
    account: 7,
    cod: 'off',
    cashDecimals: 6,
    xyzQuantum: '0.001',
  });
  s.emit({ type: 'replayComplete', through: '0', latest: '0' });
  return { orders, s };
}

const stored = (acctSeq: number, extra: object = {}) => ({
  acctSeq: String(acctSeq),
  seq: String(100 + acctSeq),
  index: 0,
  t: E,
  session: 3,
  replayed: false,
  orderId: '5001',
  clOrdId: '1',
  instrument: 42,
  side: 'buy',
  cumQty: '0',
  cumCash: '0',
  leaves: '10',
  status: 'new',
  ...extra,
});
const openOrder = {
  type: 'openOrder',
  seq: '1',
  t: E,
  orderId: '5001',
  clOrdId: '1',
  session: 3,
  instrument: 42,
  side: 'buy',
  price: '3001',
  leaves: '10',
  cumQty: '0',
  status: 'new',
};

/** The open orders 5001 and, with `two`, 5002 under it. */
function list(two: boolean) {
  const { orders, s } = session();
  const m = fakeMarket();
  act(() => {
    if (two) s.emit({ ...openOrder, orderId: '5002', clOrdId: '2' });
    s.emit(openOrder);
  });
  render(
    <>
      <OpenOrders orders={orders} market={m.store} />
      <button type="button">elsewhere</button>
    </>,
  );
  return s;
}
/** Modify 5001 and Save with the focus on it; the request's id. */
function save(s: FakeSocket): string {
  fireEvent.click(screen.getByLabelText('modify 5001'));
  fireEvent.change(screen.getByLabelText('new price 5001'), { target: { value: '1501.0' } });
  const b = screen.getByLabelText('save 5001');
  act(() => {
    b.focus();
  });
  fireEvent.click(b);
  return String(sent(s).at(-1)?.['reqId']);
}
const emit = (s: FakeSocket, ...ms: object[]) =>
  act(async () => {
    for (const m of ms) s.emit(m);
    await Promise.resolve();
  });
const replaced = (reqRef: string) => ({
  type: 'orderReplaced',
  ...stored(14, { status: 'replaced' }),
  reqRef,
  reqSession: 3,
  price: '3002',
  qty: '10',
});
const done = {
  type: 'orderDone',
  ...stored(16, { status: 'filled', leaves: '0', cumQty: '10' }),
  terminal: 'filled',
  cancelReason: null,
};
const gone = { ...openOrder, seq: '2', leaves: '0', cumQty: '10', status: 'filled' };
const rowGone = () => {
  expect(screen.queryByLabelText('cancel 5001')).toBeNull();
};

describe('N161: the focus when an order ends after its Modify', () => {
  it('goes to the next row’s Modify, the reports together or one by one', async () => {
    const s = list(true);
    await emit(s, replaced(save(s)), done, gone);
    rowGone();
    expect(document.activeElement).toBe(screen.getByLabelText('modify 5002'));
    cleanup();
    const one = list(true);
    await emit(one, replaced(save(one)));
    expect(document.activeElement).toBe(screen.getByLabelText('modify 5001'));
    await emit(one, done);
    await emit(one, gone);
    rowGone();
    expect(document.activeElement).toBe(screen.getByLabelText('modify 5002'));
  });

  it('goes to the panel when no row is left', async () => {
    const s = list(false);
    await emit(s, replaced(save(s)), done, gone);
    rowGone();
    expect(document.activeElement).toBe(screen.getByLabelText('open orders'));
  });

  it('goes to the panel, not to another order, from a field being typed in', async () => {
    const s = list(true);
    fireEvent.click(screen.getByLabelText('modify 5001'));
    act(() => {
      screen.getByLabelText('new quantity 5001').focus();
    });
    await emit(s, done);
    await emit(s, gone);
    rowGone();
    expect(document.activeElement).toBe(screen.getByLabelText('open orders'));
  });

  it('stays where the user has moved it', async () => {
    const s = list(true);
    const reqId = save(s);
    const other = screen.getByText('elsewhere');
    act(() => {
      other.focus();
    });
    await emit(s, replaced(reqId), done, gone);
    rowGone();
    expect(document.activeElement).toBe(other);
  });

  it('is not taken when it was on the page', async () => {
    const s = list(true);
    await emit(s, done, gone);
    rowGone();
    expect(document.activeElement).toBe(document.body);
  });
});
