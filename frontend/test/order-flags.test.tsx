// @vitest-environment jsdom
// Order flags and mass cancel (issues #20, #21, #22): what the ticket and
// the orders client send, against the shared WS vectors.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import type { Instrument } from '../src/store/market';
import { publishedFromWire } from '../src/units';
import { rejectText } from '../src/ui/rejects';
import { icebergQtyProblem, shownProblem, TicketPanel } from '../src/ui/Trading';
import type { OrderRequest } from '../src/wire/orders';
import { definition, FakeNet, FakeTimers, SEND } from './fake';

afterEach(() => {
  cleanup();
  localStorage.clear();
});

const quiet = {
  type: 'welcome',
  protocol: 1,
  feed: 1,
  heartbeatMs: 0,
  account: 7,
  runId: 'r',
  cashDecimals: 6,
  xyzQuantum: '0.001',
};
const sessionInfo = {
  type: 'sessionInfo',
  session: 3,
  account: 7,
  cod: 'on',
  cashDecimals: 6,
  xyzQuantum: '0.001',
};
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

const vectors = JSON.parse(
  readFileSync(join(process.cwd(), 'test/vectors/ws-orders.json'), 'utf8'),
) as { requests: { name: string; message: OrderRequest }[] };
const want = (name: string) => vectors.requests.find((r) => r.name === name)?.message;

/** Market and orders clients with the perpetual listed and an order session open. */
function trading() {
  const net = new FakeNet();
  const timers = new FakeTimers();
  const options = { url: 'u', token: 't', socket: net.factory, timers };
  const market = new MarketClient(options);
  const orders = new OrdersClient(options);
  market.start();
  const ms = net.last();
  orders.start();
  const os = net.last();
  ms.open();
  ms.emit(quiet);
  ms.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
  os.open();
  os.emit(quiet);
  orders.openSession('on');
  os.emit(sessionInfo);
  return { market, orders, os };
}
/** The ticket's More options, opened when closed (the choice is kept across renders). */
function moreOptions() {
  const more = screen.queryByRole('button', { name: /^More options/ });
  if (more !== null) fireEvent.click(more);
}
const last = (os: { sent: unknown[] }) => os.sent.at(-1) as Record<string, unknown>;

describe('reduce only (issue #21)', () => {
  it('the client sends reduceOnly only when set, as the vector', () => {
    const { orders, os } = trading();
    orders.newOrder({
      instrument: 42,
      side: 'sell',
      ordType: 'market',
      price: 0n as never,
      qty: 1n as never,
      tif: 'ioc',
      reduceOnly: true,
    });
    const m = last(os);
    expect(m).toEqual({
      ...want('new_order_reduce_only'),
      reqId: m['reqId'],
      clOrdId: m['clOrdId'],
    });
  });

  it('the ticket offers Reduce only on a market order and sends it', () => {
    const { orders, os } = trading();
    render(<TicketPanel orders={orders} instrument={instrument} />);
    fireEvent.click(screen.getByText('Market'));
    moreOptions();
    fireEvent.click(screen.getByRole('checkbox', { name: 'Reduce only' }));
    fireEvent.change(screen.getByLabelText('quantity'), { target: { value: '1' } });
    fireEvent.click(screen.getByRole('button', { name: SEND }));
    expect(last(os)).toMatchObject({ type: 'newOrder', ordType: 'market', reduceOnly: true });
  });

  it('the reject reason has its plain words', () => {
    expect(rejectText('ReduceOnlyWouldIncrease').text).toMatch(/reduce only/i);
  });
});

describe('iceberg (ADR 0031)', () => {
  it('the client sends displayQty only when set, as the vector', () => {
    const { orders, os } = trading();
    orders.newOrder({
      instrument: 42,
      side: 'buy',
      ordType: 'limit',
      price: 3001n as never,
      qty: 10n as never,
      tif: 'gtc',
      displayQty: 2n as never,
    });
    const m = last(os);
    expect(m).toEqual({ ...want('new_order_iceberg'), reqId: m['reqId'], clOrdId: m['clOrdId'] });
  });

  it('the ticket shows a part at a time on a GTC limit order, and says why it cannot', () => {
    const { orders, os } = trading();
    render(<TicketPanel orders={orders} instrument={instrument} />);
    moreOptions();
    fireEvent.change(screen.getByLabelText('quantity'), { target: { value: '5' } });
    fireEvent.change(screen.getByLabelText('price'), { target: { value: '100' } });
    const shown = screen.getByLabelText('Show at a time');
    fireEvent.change(shown, { target: { value: '6' } });
    expect(shown.getAttribute('aria-invalid')).toBe('true');
    const before = os.sent.length;
    fireEvent.click(screen.getByRole('button', { name: SEND }));
    expect(os.sent.length).toBe(before);
    fireEvent.change(shown, { target: { value: '0.5' } });
    expect(shown.getAttribute('aria-invalid')).toBe('false');
    fireEvent.click(screen.getByRole('button', { name: SEND }));
    expect(last(os)).toMatchObject({ type: 'newOrder', qty: '500', displayQty: '50' });
    // Only an order that rests can hide a part.
    fireEvent.change(screen.getByLabelText('time in force'), { target: { value: 'ioc' } });
    expect(screen.queryByLabelText('Show at a time')).toBeNull();
  });

  it('a part under a hundredth of the quantity is named with the least that goes', () => {
    expect(shownProblem(instrument, '0.01', '1')).toBeNull();
    expect(shownProblem(instrument, '0.01', '1.01')).toMatch(/at least 0\.02/);
    const large = { ...instrument, minQty: 5n } as unknown as Instrument;
    expect(shownProblem(large, '0.04', '1')).toMatch(/at least 0\.05/);
  });

  it.each([
    ['0', 'Show at least 0.01 at a time'],
    ['-1', 'Show at least 0.01 at a time'],
    ['abc', 'Show at a time is not a number'],
    ['0.015', 'Show at a time must be a multiple of the lot 0.01'],
    ['2', 'Show at a time is more than the quantity'],
    ['9'.repeat(40), 'Show at a time is more than the quantity'],
  ])('%s to show is refused in plain words', (shown, words) => {
    expect(shownProblem(instrument, shown, '1')).toBe(words);
  });

  it('a change of quantity is held at a hundred times what the order shows', () => {
    const shows = 3n as never;
    expect(icebergQtyProblem(instrument, shows, '3')).toBeNull();
    expect(icebergQtyProblem(instrument, shows, '0.02')).toBeNull();
    expect(icebergQtyProblem(instrument, shows, '3.01')).toBe(
      'This order shows 0.03 at a time, so its quantity can be at most 3.00.',
    );
  });
});

describe('post only (issue #20)', () => {
  it('the client sends postOnly only when set, as the vector', () => {
    const { orders, os } = trading();
    orders.newOrder({
      instrument: 42,
      side: 'buy',
      ordType: 'limit',
      price: 3001n as never,
      qty: 10n as never,
      tif: 'gtc',
      postOnly: true,
    });
    const m = last(os);
    expect(m).toEqual({ ...want('new_order_post_only'), reqId: m['reqId'], clOrdId: m['clOrdId'] });
    os.emit({
      type: 'edgeReject',
      refTemplate: 'newOrder',
      reqRef: m['reqId'],
      clOrdId: m['clOrdId'],
      orderId: '0',
      reason: 'IngressFull',
      text: '',
    });
    const sent = orders.newOrder({
      instrument: 42,
      side: 'buy',
      ordType: 'limit',
      price: 3001n as never,
      qty: 10n as never,
      tif: 'gtc',
      postOnly: false,
    });
    expect(sent).not.toBeNull();
    expect(last(os)['type']).toBe('newOrder');
    expect('postOnly' in last(os)).toBe(false);
  });

  it('the ticket offers Post only on a limit order and sends it', () => {
    const { orders, os } = trading();
    render(<TicketPanel orders={orders} instrument={instrument} />);
    moreOptions();
    fireEvent.click(screen.getByRole('checkbox', { name: 'Post only' }));
    fireEvent.change(screen.getByLabelText('price'), { target: { value: '1500' } });
    fireEvent.change(screen.getByLabelText('quantity'), { target: { value: '1' } });
    fireEvent.click(screen.getByRole('button', { name: SEND }));
    expect(last(os)).toMatchObject({ type: 'newOrder', ordType: 'limit', postOnly: true });
  });

  it('a market order has no Post only', () => {
    const { orders } = trading();
    render(<TicketPanel orders={orders} instrument={instrument} />);
    fireEvent.click(screen.getByText('Market'));
    moreOptions();
    expect(screen.queryByRole('checkbox', { name: 'Post only' })).toBeNull();
  });

  it('the reject reason has its plain words', () => {
    expect(rejectText('PostOnlyWouldCross').text).toMatch(/post only/i);
  });
});
