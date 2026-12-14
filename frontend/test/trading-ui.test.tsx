// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { OrdersClient } from '../src/client/orders';
import type { Instrument } from '../src/store/market';
import { publishedFromWire } from '../src/units';
import { TicketPanel } from '../src/ui/Trading';
import { FakeNet, FakeTimers, SEND } from './fake';

/** TIF and the COD choice are under the ticket's More (QA 57): open them. */
function moreOptions() {
  const more = screen.queryByRole('button', { name: /^More options/ });
  if (more !== null) fireEvent.click(more);
}

afterEach(cleanup);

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

function connected() {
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
  return { orders, s };
}

describe('the ticket and the order session', () => {
  it('no Send until the user opens a session from the ticket (no session panel)', () => {
    const { orders, s } = connected();
    render(<TicketPanel orders={orders} instrument={instrument} />);
    expect(screen.queryByRole('button', { name: SEND })).toBeNull();
    expect(screen.queryByLabelText('order session')).toBeNull();
    moreOptions();
    // The ticket's (the Stop tab's copy is under it, hidden).
    const ticket = within(screen.getByRole('form', { name: 'order ticket' }));
    expect(ticket.getByLabelText<HTMLInputElement>(/Cancel on disconnect/).checked).toBe(true);
    fireEvent.click(screen.getByText('Open order session'));
    expect(s.sent.at(-1)).toEqual({ type: 'openSession', id: 2, cod: 'on' });
    act(() => {
      s.emit({
        type: 'sessionInfo',
        session: 3,
        account: 7,
        cod: 'on',
        cashDecimals: 6,
        xyzQuantum: '0.001',
      });
    });
    // An empty ticket is not sendable, and says why.
    expect(screen.getByRole<HTMLButtonElement>('button', { name: SEND }).disabled).toBe(true);
    expect(screen.getByText('Enter a quantity')).toBeTruthy();
    fireEvent.change(screen.getByLabelText('quantity'), { target: { value: '0.10' } });
    expect(screen.getByText('Enter a price')).toBeTruthy();
    fireEvent.change(screen.getByLabelText('price'), { target: { value: '1500.5' } });
    expect(screen.getByRole<HTMLButtonElement>('button', { name: SEND }).disabled).toBe(false);
  });

  it('refuses a price that is not a whole tick and sends nothing', () => {
    const { orders, s } = connected();
    orders.openSession('off');
    s.emit({
      type: 'sessionInfo',
      session: 3,
      account: 7,
      cod: 'off',
      cashDecimals: 6,
      xyzQuantum: '0.001',
    });
    render(<TicketPanel orders={orders} instrument={instrument} />);
    fireEvent.change(screen.getByLabelText('price'), { target: { value: '1500.25' } });
    fireEvent.change(screen.getByLabelText('quantity'), { target: { value: '0.10' } });
    // Off the tick grid: Send is disabled and the ticket says why.
    expect(screen.getByRole<HTMLButtonElement>('button', { name: SEND }).disabled).toBe(true);
    expect(screen.getByText('Price must be a multiple of the tick 0.5')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: SEND }));
    expect((s.sent as { type: string }[]).some((m) => m.type === 'newOrder')).toBe(false);
    fireEvent.change(screen.getByLabelText('price'), { target: { value: '1500.5' } });
    fireEvent.click(screen.getByRole('button', { name: SEND }));
    expect(s.sent.at(-1)).toMatchObject({ type: 'newOrder', price: '3001', qty: '10' });
  });
});
