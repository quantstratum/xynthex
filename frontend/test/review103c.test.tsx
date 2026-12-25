// @vitest-environment jsdom
// !103 follow-up notes 1 to 4 (approval of 6c2666a); after the !103 re-review: P1 to P3, P5, P7 to P9, and the three mutations
// that survived (cancel without the session guard, StreamNote's
// disconnected note, the reqSession check).
import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { NO_ANSWER_MS, OrdersClient } from '../src/client/orders';
import type { Instrument, MarketStore } from '../src/store/market';
import { publishedFromWire } from '../src/units';
import { OpenOrders, TicketPanel } from '../src/ui/Trading';
import { FakeNet, FakeTimers, type FakeSocket, SEND } from './fake';

afterEach(cleanup);

const E = '1806048000000000000';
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
const info = (session: number) => ({
  type: 'sessionInfo',
  session,
  account: 7,
  cod: 'off',
  cashDecimals: 6,
  xyzQuantum: '0.001',
});
const stored = (acctSeq: number, extra: object = {}) => ({
  acctSeq: String(acctSeq),
  seq: String(100 + acctSeq),
  index: 0,
  t: E,
  session: 3,
  replayed: false,
  ...extra,
});
const asOf = (extra: object = {}) => ({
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
const sent = (s: FakeSocket) => s.sent as { type: string; [k: string]: unknown }[];

function setup() {
  const net = new FakeNet();
  const timers = new FakeTimers();
  const orders = new OrdersClient({ url: 'u', token: 't', socket: net.factory, timers });
  orders.start();
  net.last().open();
  net.last().emit(welcome);
  return { net, timers, orders, s: net.last(), account: orders.account };
}
function open(s: FakeSocket, orders: OrdersClient, session = 3) {
  orders.openSession('off');
  s.emit(info(session));
}

const market = {
  instrument: () => undefined,
  // The rows subscribe to their instrument (XM8-02): the stub has none.
  subscribe: () => () => undefined,
  version: () => 0,
} as unknown as MarketStore;

/** An open order 5001 in the view (snapshot, then its update). */
function withOrder(s: FakeSocket) {
  s.emit({
    type: 'accountSnapshot',
    id: 1,
    seq: '50',
    t: E,
    orders: [],
    positions: [],
    collateral: null,
    liquidation: null,
  });
  s.emit({
    type: 'openOrder',
    seq: '51',
    t: E,
    orderId: '5001',
    clOrdId: '1',
    session: 3,
    instrument: 42,
    side: 'buy',
    price: '1',
    leaves: '10',
    cumQty: '0',
    status: 'new',
  });
}

function wait(timers: FakeTimers, s: FakeSocket) {
  act(() => {
    for (let waited = 0; waited < NO_ANSWER_MS; waited += 2000) {
      timers.advance(2000);
      s.emit({ type: 'heartbeat', feedSeq: '1', releaseT: '1' });
    }
  });
}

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

describe('note 1: Dismiss says the order may still be live', () => {
  it('the ticket warns that sending again can create a second order', () => {
    const { s, timers, orders } = setup();
    open(s, orders);
    render(<TicketPanel orders={orders} instrument={instrument} />);
    fireEvent.change(screen.getByLabelText('price'), { target: { value: '1500' } });
    fireEvent.change(screen.getByLabelText('quantity'), { target: { value: '0.01' } });
    fireEvent.click(screen.getByRole('button', { name: SEND }));
    wait(timers, s);
    fireEvent.change(screen.getByLabelText('price'), { target: { value: '1500.5' } });
    // Whole, in a notice of its own, not at the end of the cut status line (QA N89).
    const notice = screen.getByRole('alert');
    expect(notice.textContent).toMatch(
      /may still be live.*sending\s+again can create a second order/s,
    );
    expect(screen.getByRole('status').textContent).not.toMatch(/may still be live/);
    fireEvent.click(within(notice).getByText('Dismiss'));
    expect(screen.queryByRole('alert')).toBeNull();
    expect(orders.pendingRequest('newOrder')).toBeUndefined();
  });
});

describe('note 2: an unanswered cancel can be dismissed', () => {
  it('the row stuck on Cancelling offers Dismiss after the wait, which frees Cancel', () => {
    const { s, timers, orders } = setup();
    open(s, orders);
    withOrder(s);
    const view = render(<OpenOrders orders={orders} market={market} />);
    fireEvent.click(screen.getByLabelText('cancel 5001'));
    expect(screen.getByLabelText('cancel 5001').textContent).toBe('Cancelling');
    expect(screen.queryByLabelText('dismiss cancel 5001')).toBeNull();
    wait(timers, s);
    // The UI re-reads the clock on its tick; force one render.
    view.rerender(<OpenOrders orders={orders} market={market} />);
    fireEvent.click(screen.getByLabelText('dismiss cancel 5001'));
    expect(screen.getByLabelText<HTMLButtonElement>('cancel 5001').disabled).toBe(false);
    expect(sent(s).filter((m) => m.type === 'cancelOrder').length).toBe(1);
  });
});

describe('note 3: an ended cancel keeps its reason', () => {
  it('"ended: filled" stays when cancelRejected arrives; the reject is detail', () => {
    const { s, orders } = setup();
    open(s, orders);
    const reqId = orders.cancel(5001n) ?? '';
    s.emit({
      type: 'orderDone',
      ...stored(1),
      ...asOf({ leaves: '0', status: 'filled', cumQty: '10' }),
      terminal: 'filled',
      cancelReason: null,
    });
    s.emit({
      type: 'cancelRejected',
      ...stored(2),
      ...asOf({ leaves: '0', status: 'filled' }),
      reqRef: reqId,
      reqSession: 3,
      reason: 'UnknownOrder',
    });
    expect(orders.request(reqId)).toMatchObject({
      state: 'ended',
      reason: 'filled',
      detail: 'UnknownOrder',
    });
  });
});

describe('note 4: an ended order cannot be cancelled before the view update', () => {
  it('after its done report the row Cancel is disabled while the row is still shown', () => {
    const { s, orders } = setup();
    open(s, orders);
    withOrder(s);
    render(<OpenOrders orders={orders} market={market} />);
    expect(screen.getByLabelText<HTMLButtonElement>('cancel 5001').disabled).toBe(false);
    act(() => {
      s.emit({
        type: 'orderDone',
        ...stored(1),
        ...asOf({ leaves: '0', status: 'filled', cumQty: '10' }),
        terminal: 'filled',
        cancelReason: null,
      });
    });
    const b = screen.getByLabelText<HTMLButtonElement>('cancel 5001');
    expect(b.disabled).toBe(true);
    expect(b.textContent).toBe('Ended');
    expect(orders.cancel(5001n)).not.toBeNull(); // the client still sends; the UI guards
  });
});
