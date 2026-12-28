// @vitest-environment jsdom
// QA N160: a Modify whose new price meets an order of the same account ends
// the order. Its row goes away, so the panel says what happened, outside it.
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { OrdersClient } from '../src/client/orders';
import type { Instrument, MarketStore } from '../src/store/market';
import { publishedFromWire, type Lots, type Ticks } from '../src/units';
import { ModifyEndNote, OpenOrders } from '../src/ui/Trading';
import { bookReason } from '../src/wire/orders';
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

/** Both views, an open order and a Modify sent from its row; the request's id. */
function modified() {
  const { orders, s } = session();
  const m = fakeMarket();
  act(() => {
    s.emit(openOrder);
  });
  render(
    <>
      <ModifyEndNote orders={orders} market={m.store} />
      <OpenOrders orders={orders} market={m.store} />
    </>,
  );
  fireEvent.click(screen.getByLabelText('modify 5001'));
  fireEvent.change(screen.getByLabelText('new price 5001'), { target: { value: '1501.0' } });
  fireEvent.click(screen.getByLabelText('save 5001'));
  return { orders, s, reqId: String(sent(s).at(-1)?.['reqId']) };
}
const refused = (reqRef: string, reason: string, subCode: number) => ({
  type: 'replaceRejected',
  ...stored(14),
  reqRef,
  reqSession: 3,
  reason,
  subCode,
});
const done = (cancelReason: string, extra: object = {}) => ({
  type: 'orderDone',
  ...stored(15, { status: 'cancelled', leaves: '0', ...extra }),
  terminal: 'cancelled',
  cancelReason,
});
const gone = { ...openOrder, seq: '2', leaves: '0', status: 'cancelled' };
const notes = () =>
  screen
    .getAllByRole('status')
    .map((e) => e.textContent)
    .filter((t) => t.trim() !== '');
const OWN =
  'Order 5001 on XYZ-PERP was cancelled: the new price would trade with your own order · BookRefused (SelfTradePrevention)';

describe('N160: an order its own Modify ended', () => {
  it('is said outside its row, once, and stays when the row is gone', () => {
    const { orders, s, reqId } = modified();
    act(() => {
      s.emit(refused(reqId, 'BookRefused', 6));
      s.emit(done('replaceRejected'));
    });
    expect(notes()).toEqual([OWN]);
    expect(screen.queryByText(/Modify rejected/)).toBeNull();
    act(() => {
      s.emit(gone);
    });
    expect(screen.queryByLabelText('modify 5001')).toBeNull();
    expect(notes()).toEqual([OWN]);
    expect(orders.request(reqId)?.reason).toBe('BookRefused (SelfTradePrevention)');
    // Account events say the same reason.
    expect(orders.account.rejectionList()[0]).toMatchObject({ text: 'SelfTradePrevention' });
  });

  it('goes with the next request', () => {
    const { orders, s, reqId } = modified();
    act(() => {
      s.emit(refused(reqId, 'BookRefused', 6));
      s.emit(done('replaceRejected'));
    });
    act(() => {
      orders.cancel(5002n);
    });
    expect(notes()).toEqual([]);
  });

  it('says the rest was cancelled when the Modify traded first', () => {
    const { s, reqId } = modified();
    act(() => {
      s.emit({
        type: 'orderReplaced',
        ...stored(14, { status: 'replaced' }),
        reqRef: reqId,
        reqSession: 3,
        price: '3002',
        qty: '10',
      });
      s.emit(done('selfTradePrevention', { cumQty: '4' }));
    });
    expect(notes()).toEqual([
      'The rest of order 5001 on XYZ-PERP was cancelled: at the new price it would trade with your own order',
    ]);
  });

  it('any other refusal keeps the order and is said in its row', () => {
    const { orders, s, reqId } = modified();
    act(() => {
      s.emit(refused(reqId, 'PostOnlyWouldCross', 0));
    });
    expect(orders.endedByModify()).toBeNull();
    expect(notes()).toHaveLength(1);
    expect(notes()[0]).toMatch(/^Modify rejected: /);
  });

  it('an order that ends without a Modify, or in a replay, says nothing', () => {
    const { orders, s } = session();
    s.emit(openOrder);
    s.emit(done('selfTradePrevention'));
    expect(orders.endedByModify()).toBeNull();
    const again = orders.replace(5002n, 3002n as Ticks, 1n as Lots);
    s.emit({ ...refused(again ?? '', 'BookRefused', 6), orderId: '5002', acctSeq: '16' });
    s.emit({ ...done('replaceRejected'), orderId: '5002', acctSeq: '17', replayed: true });
    expect(orders.endedByModify()).toBeNull();
  });

  it('names only the book refusals it knows', () => {
    expect(bookReason('BookRefused', 6)).toBe('SelfTradePrevention');
    expect(bookReason('BookRefused', 99)).toBe('');
    expect(bookReason('PriceBand', 6)).toBe('');
  });
});
