// @vitest-environment jsdom
// QA 29: "Open order session" right after "Close order session" got
// `SessionLimit` and the 30 s busy wait. The hello is the connection's one
// authentication and a logon consumes it, so the edge answers a second
// `openSession` on the same socket, even after `closeSession`, with
// `SessionLimit` (gateway.md 13.8.4). A reopen goes on a new socket.
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import type { Instrument } from '../src/store/market';
import { publishedFromWire } from '../src/units';
import { TopBar } from '../src/ui/Shell';
import { TicketPanel } from '../src/ui/Trading';
import { FakeNet, FakeTimers, type FakeSocket } from './fake';

afterEach(cleanup);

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
const info = (session: number, cod: string) => ({
  type: 'sessionInfo',
  session,
  account: 7,
  cod,
  cashDecimals: 6,
  xyzQuantum: '0.001',
});
const closedReport = (session: number) => ({
  type: 'sessionClosed',
  acctSeq: '1',
  seq: '120',
  index: 0,
  t: '1806048000000000000',
  session,
  replayed: false,
  closeReason: 'logout',
  cancelled: 0,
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

const types = (s: FakeSocket) => (s.sent as { type: string }[]).map((m) => m.type);

/** Connected and welcomed, a session opened and then closed by the user. */
function closedByUser() {
  const net = new FakeNet();
  const timers = new FakeTimers();
  const orders = new OrdersClient({ url: 'u', token: 't', socket: net.factory, timers });
  orders.start();
  const s = net.last();
  s.open();
  s.emit(welcome);
  expect(orders.openSession('off')).toBe(true);
  s.emit(info(3, 'off'));
  expect(orders.closeSession()).toBe(true);
  expect(orders.account.sessionState()).toBe('closing');
  s.emit(closedReport(3));
  expect(orders.account.sessionState()).toBe('closed');
  return { net, timers, orders, s };
}

describe('a reopen after the user closed the session (QA 29)', () => {
  it('goes on a new socket, not on the one whose logon is spent', () => {
    const { net, timers, orders, s } = closedByUser();
    expect(orders.openSession('on')).toBe(true);
    // Nothing more on the old socket: the edge would answer SessionLimit.
    expect(types(s).filter((t) => t === 'openSession')).toHaveLength(1);
    expect(s.closed).toBe(true);
    expect(orders.reopening()).toBe(true);
    timers.advance(0);
    const fresh = net.last();
    expect(fresh).not.toBe(s);
    fresh.open();
    fresh.emit(welcome);
    expect(types(fresh)).toEqual(['hello', 'subscribe', 'openSession']);
    expect(fresh.sent.at(-1)).toMatchObject({ type: 'openSession', cod: 'on' });
    expect(orders.reopening()).toBe(false);
    expect(orders.account.sessionState()).toBe('opening');
    fresh.emit(info(4, 'on'));
    expect(orders.account.sessionState()).toBe('open');
    expect(orders.logonRefusal()).toBeNull();
    expect(orders.openRetryAt()).toBeNull();
  });

  it('a second click while the new socket connects sends nothing more', () => {
    const { net, timers, orders } = closedByUser();
    expect(orders.openSession('on')).toBe(true);
    expect(orders.openSession('on')).toBe(false);
    timers.advance(0);
    const fresh = net.last();
    fresh.open();
    fresh.emit(welcome);
    expect(types(fresh).filter((t) => t === 'openSession')).toHaveLength(1);
    expect(net.sockets).toHaveLength(2);
  });

  it('a loss of the new socket before its welcome drops the open (ADR 0015)', () => {
    const { net, timers, orders } = closedByUser();
    orders.openSession('on');
    timers.advance(0);
    net.last().drop();
    expect(orders.reopening()).toBe(false);
    timers.advance(60_000);
    const later = net.last();
    later.open();
    later.emit(welcome);
    expect(types(later)).not.toContain('openSession');
    expect(orders.account.sessionState()).toBe('closed');
  });

  it('the first open of a socket goes on it at once', () => {
    const net = new FakeNet();
    const timers = new FakeTimers();
    const orders = new OrdersClient({ url: 'u', token: 't', socket: net.factory, timers });
    orders.start();
    const s = net.last();
    s.open();
    s.emit(welcome);
    expect(orders.openSession('on')).toBe(true);
    expect(types(s)).toContain('openSession');
    expect(orders.reopening()).toBe(false);
    expect(net.sockets).toHaveLength(1);
  });

  it('a session lost with its socket reopens on the new one at once', () => {
    const { net, timers, orders } = closedByUser();
    // The old socket drops on its own: the next one's logon is unused.
    net.last().drop();
    timers.advance(60_000);
    const fresh = net.last();
    fresh.open();
    fresh.emit(welcome);
    expect(orders.openSession('on')).toBe(true);
    expect(types(fresh)).toContain('openSession');
    expect(orders.reopening()).toBe(false);
  });

  it('the ticket says Opening, not Reconnecting, while the new socket connects', () => {
    const { net, timers, orders } = closedByUser();
    render(<TicketPanel orders={orders} instrument={instrument} />);
    fireEvent.click(screen.getByText('Open order session'));
    const opening = screen.getByRole<HTMLButtonElement>('button', {
      name: 'Opening the order session…',
    });
    expect(opening.disabled).toBe(true);
    expect(screen.queryByText('Reconnecting…')).toBeNull();
    expect(screen.queryByText(/SessionLimit/)).toBeNull();
    act(() => {
      timers.advance(0);
      net.last().open();
      net.last().emit(welcome);
      net.last().emit(info(4, 'on'));
    });
    expect(orders.account.sessionState()).toBe('open');
    expect(screen.queryByText(/SessionLimit/)).toBeNull();
  });
});

describe('the header during the reopen (QA 30b)', () => {
  it('announces the orders stream as opening, not reconnecting', () => {
    const { net, timers, orders } = closedByUser();
    const market = new MarketClient({ url: 'm', token: 't', socket: net.factory, timers });
    render(
      <TopBar
        market={market}
        orders={orders}
        selected={null}
        onSelect={() => undefined}
        phase="live"
      />,
    );
    const status = () =>
      screen.getAllByRole('status').find((e) => e.textContent.startsWith('orders'))?.textContent;
    act(() => {
      orders.openSession('on');
    });
    expect(orders.reopening()).toBe(true);
    expect(status()).toBe('orders opening');
    act(() => {
      timers.advance(0);
    });
    expect(status()).toBe('orders opening');
    const fresh = net.last();
    act(() => {
      fresh.open();
    });
    expect(status()).toBe('orders opening');
    act(() => {
      fresh.emit(welcome);
    });
    expect(orders.reopening()).toBe(false);
    expect(status()).toBe('orders opening');
    act(() => {
      fresh.emit(info(4, 'on'));
    });
    expect(status()).toBe('orders live');
  });
});
