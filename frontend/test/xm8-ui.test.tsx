// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { OrdersClient } from '../src/client/orders';
import type { Instrument } from '../src/store/market';
import { publishedFromWire } from '../src/units';
import { TokenGate } from '../src/ui/TokenGate';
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
  return { orders, s };
}

describe('the ticket (XM8-02)', () => {
  it('closed entry disables Send and says why; nothing is sent', () => {
    const { orders, s } = session();
    render(
      <TicketPanel
        orders={orders}
        instrument={instrument}
        closed="Market closed: the run is sealing."
      />,
    );
    expect(screen.getByRole<HTMLButtonElement>('button', { name: /run is sealing/ }).disabled).toBe(
      true,
    );
    expect(screen.queryByRole('button', { name: SEND })).toBeNull();
    const before = s.sent.length;
    fireEvent.submit(screen.getByLabelText('order ticket'));
    expect(s.sent.length).toBe(before);
  });

  it('steppers move by tick and lot within min and max; market sends price 0', () => {
    const { orders, s } = session();
    render(<TicketPanel orders={orders} instrument={instrument} />);
    fireEvent.click(screen.getByLabelText('price up'));
    fireEvent.click(screen.getByLabelText('price up'));
    expect(screen.getByLabelText<HTMLInputElement>('price').value).toBe('1.0');
    fireEvent.click(screen.getByLabelText('quantity down'));
    expect(screen.getByLabelText<HTMLInputElement>('quantity').value).toBe('0.01');
    fireEvent.click(screen.getByText('Market'));
    moreOptions();
    fireEvent.change(screen.getByLabelText('time in force'), { target: { value: 'ioc' } });
    act(() => {
      fireEvent.click(screen.getByRole('button', { name: SEND }));
    });
    expect(s.sent.at(-1)).toMatchObject({
      type: 'newOrder',
      ordType: 'market',
      tif: 'ioc',
      qty: '1',
    });
  });
});

describe('the login (XM8-02)', () => {
  it('shows the rejection, the connecting steps and the protocol mismatch', () => {
    const { rerender } = render(<TokenGate onToken={() => undefined} error="NotAuthorized" />);
    expect(screen.getByRole('alert').textContent).toMatch(
      /The gateway answered error · reason NotAuthorized\./,
    );
    expect(screen.getByText('Try again')).toBeTruthy();
    rerender(
      <TokenGate onToken={() => undefined} error={null} connecting onCancel={() => undefined} />,
    );
    expect(screen.getByText('Connecting')).toBeTruthy();
    rerender(<TokenGate onToken={() => undefined} error="Unsupported" />);
    expect(screen.getByText('Reload')).toBeTruthy();
  });
});
