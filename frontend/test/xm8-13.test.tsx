// @vitest-environment jsdom
// XM8-13: order feedback and focus (each reproduced on the build before it).
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { OrdersClient } from '../src/client/orders';
import type { Instrument, MarketStore } from '../src/store/market';
import { publishedFromWire } from '../src/units';
import { fillNote, OpenOrders, TicketPanel } from '../src/ui/Trading';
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
const sessionInfo = {
  type: 'sessionInfo',
  session: 3,
  account: 7,
  cod: 'off',
  cashDecimals: 6,
  xyzQuantum: '0.001',
};
const stored = (acctSeq: number) => ({
  acctSeq: String(acctSeq),
  seq: String(100 + acctSeq),
  index: 0,
  t: E,
  session: 3,
  replayed: false,
});
const asOf = (extra: object = {}) => ({
  orderId: '5001',
  clOrdId: '1',
  instrument: 42,
  side: 'buy',
  cumQty: '0',
  cumCash: '0',
  leaves: '200',
  status: 'new',
  ...extra,
});
const openOrder = (seq: number, extra: object = {}) => ({
  type: 'openOrder',
  seq: String(seq),
  t: E,
  orderId: '5001',
  clOrdId: '1',
  session: 3,
  instrument: 42,
  side: 'buy',
  price: '3001',
  leaves: '200',
  cumQty: '0',
  status: 'new',
  ...extra,
});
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
const market = {
  instrument: (id: number) => (id === 42 ? instrument : undefined),
  mark: () => null,
  subscribe: () => () => undefined,
  version: () => 0,
} as unknown as MarketStore;
const sent = (s: FakeSocket) => s.sent as { type: string; [k: string]: unknown }[];

function setup() {
  const net = new FakeNet();
  const timers = new FakeTimers();
  const orders = new OrdersClient({ url: 'u', token: 't', socket: net.factory, timers });
  orders.start();
  net.last().open();
  net.last().emit(welcome);
  return { orders, s: net.last() };
}
const openSession = (s: FakeSocket, orders: OrdersClient) => {
  act(() => {
    orders.openSession('off');
    s.emit(sessionInfo);
  });
};

describe('a rejected Modify is said in its row', () => {
  it('shows and announces the reason, as a rejected order does', () => {
    const { s, orders } = setup();
    openSession(s, orders);
    act(() => {
      s.emit(openOrder(10));
    });
    render(<OpenOrders orders={orders} market={market} />);
    fireEvent.click(screen.getByLabelText('modify 5001'));
    fireEvent.change(screen.getByLabelText(/new price/), { target: { value: '1600' } });
    fireEvent.click(screen.getByLabelText('save 5001'));
    const req = sent(s).at(-1);
    expect(req?.type).toBe('replaceOrder');
    act(() => {
      s.emit({
        type: 'replaceRejected',
        ...stored(11),
        ...asOf(),
        reqRef: req?.reqId,
        reqSession: 3,
        reason: 'PriceBand',
        subCode: 0,
      });
    });
    const status = screen
      .getAllByRole('status')
      .find((e) => e.textContent.includes('Modify rejected'));
    expect(status?.textContent).toMatch(/Modify rejected: .*price range · PriceBand/);
  });
});

describe('fillNote measures against the order after Modify', () => {
  it('a Modify that lowered the open quantity is not "cancelled"', () => {
    const { s, orders } = setup();
    openSession(s, orders);
    let clOrd = '';
    act(() => {
      orders.newOrder({
        instrument: 42,
        side: 'buy',
        ordType: 'limit',
        price: 1998n as never,
        qty: 200n as never,
        tif: 'gtc',
        close: false,
      });
      const r = sent(s).at(-1);
      clOrd = String(r?.clOrdId);
      s.emit({
        type: 'orderAccepted',
        ...stored(1),
        ...asOf({ clOrdId: clOrd }),
        reqRef: r?.reqId,
        reqSession: 3,
        limit: '1998',
      });
      s.emit({
        type: 'fill',
        ...stored(2),
        ...asOf({ clOrdId: clOrd, cumQty: '100', leaves: '100', status: 'partiallyFilled' }),
        tradeId: '1',
        liquidity: 'maker',
        price: '1998',
        qty: '100',
      });
      // Modify: the open 1.00 becomes 0.50 (the whole is 1.50 now).
      s.emit({
        type: 'orderReplaced',
        ...stored(3),
        ...asOf({ clOrdId: clOrd, cumQty: '100', leaves: '50', status: 'partiallyFilled' }),
        reqRef: '99',
        reqSession: 3,
        price: '1997',
        qty: '50',
      });
      s.emit({
        type: 'fill',
        ...stored(4),
        ...asOf({ clOrdId: clOrd, cumQty: '150', leaves: '0', status: 'filled' }),
        tradeId: '2',
        liquidity: 'maker',
        price: '1997',
        qty: '50',
      });
      s.emit({
        type: 'orderDone',
        ...stored(5),
        ...asOf({ clOrdId: clOrd, cumQty: '150', leaves: '0', status: 'filled' }),
        terminal: 'filled',
        cancelReason: null,
      });
    });
    const note = fillNote(orders, instrument, 5001n, BigInt(clOrd), 3);
    expect(note).not.toMatch(/cancelled/);
    expect(note).toMatch(/^Filled 1\.50/);
  });
});

describe('focus never falls to the page', () => {
  it('Send: the ticket holds focus while pending, then Send again', () => {
    const { s, orders } = setup();
    openSession(s, orders);
    render(<TicketPanel orders={orders} instrument={instrument} />);
    fireEvent.change(screen.getByLabelText('price'), { target: { value: '1500' } });
    fireEvent.change(screen.getByLabelText('quantity'), { target: { value: '0.01' } });
    const send = screen.getByRole<HTMLButtonElement>('button', { name: SEND });
    send.focus();
    fireEvent.click(send);
    expect(send.disabled).toBe(true);
    // A disabled button loses focus in a browser (jsdom keeps it): the
    // ticket holds it meanwhile.
    expect(document.activeElement).toBe(screen.getByRole('form', { name: 'order ticket' }));
    const r = sent(s).at(-1);
    act(() => {
      s.emit({
        type: 'orderRejected',
        ...stored(1),
        ...asOf({ orderId: '0', clOrdId: String(r?.clOrdId) }),
        reqRef: r?.reqId,
        reqSession: 3,
        reason: 'PriceBand',
        subCode: 0,
        text: '',
      });
    });
    expect(document.activeElement).toBe(screen.getByRole('button', { name: SEND }));
  });

  it('Open order session: focus goes to the first field once open', () => {
    const { s, orders } = setup();
    render(<TicketPanel orders={orders} instrument={instrument} />);
    const b = screen.getByText<HTMLButtonElement>('Open order session');
    b.focus();
    fireEvent.click(b);
    act(() => {
      s.emit(sessionInfo);
    });
    expect(document.activeElement).toBe(screen.getByLabelText('price'));
  });

  it('Cancel: focus goes to the next row, then to the panel', () => {
    const { s, orders } = setup();
    openSession(s, orders);
    act(() => {
      s.emit(openOrder(10));
      s.emit(openOrder(11, { orderId: '5002', clOrdId: '2', price: '3002' }));
    });
    render(<OpenOrders orders={orders} market={market} />);
    const first = screen.getByLabelText<HTMLButtonElement>('cancel 5001');
    first.focus();
    fireEvent.click(first);
    expect(document.activeElement).toBe(screen.getByLabelText('cancel 5002'));
  });

  it('Close prefill: focus goes to the prefilled Send', () => {
    const { s, orders } = setup();
    openSession(s, orders);
    render(
      <TicketPanel
        orders={orders}
        instrument={instrument}
        prefill={{ n: 1, side: 'sell', qty: 150n as never, close: true }}
      />,
    );
    expect(document.activeElement).toBe(screen.getByRole('button', { name: SEND }));
  });
});
