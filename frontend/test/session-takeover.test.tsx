// @vitest-environment jsdom
// Session takeover (gateway.md 5.2 step 2a): an account has one order
// session, and another tab or device of the account may hold it. On
// `SessionLimit` the ticket offers "Take over session" instead of "Close
// connection" (which only closed this tab's own connection). A tab whose
// session was taken over says so and opens nothing by itself, not at once
// and not at the next run change, so two tabs never fight over the
// session. The run change reopen never takes over.
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import type { Instrument } from '../src/store/market';
import { publishedFromWire } from '../src/units';
import { ReconnectBanner } from '../src/ui/RunStates';
import { TAKE_OVER_NOTE, TicketPanel } from '../src/ui/Trading';
import { FakeNet, FakeTimers, SEND, type FakeSocket } from './fake';

afterEach(cleanup);

const welcome = (runId = 'aaaa1111-0000') => ({
  type: 'welcome',
  protocol: 1,
  feed: 1,
  heartbeatMs: 0,
  account: 7,
  runId,
  cashDecimals: 6,
  xyzQuantum: '0.001',
});
const sessionInfo = (session: number, cod = 'on') => ({
  type: 'sessionInfo',
  session,
  account: 7,
  cod,
  cashDecimals: 6,
  xyzQuantum: '0.001',
});
const sessionClosed = (session: number, closeReason: string, cancelled = 0) => ({
  type: 'sessionClosed',
  acctSeq: '1',
  seq: '120',
  index: 0,
  t: '1806048000000000000',
  session,
  replayed: false,
  closeReason,
  cancelled,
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

const opens = (s: FakeSocket) =>
  (s.sent as { type: string }[]).filter((m) => m.type === 'openSession') as {
    type: string;
    id: number;
    cod: string;
    takeover?: boolean;
  }[];

function clients() {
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
  ms.emit(welcome());
  os.open();
  os.emit(welcome());
  return { net, timers, market, orders, os };
}

/** An open refused with `SessionLimit`: another tab holds the account's session. */
function refused() {
  const c = clients();
  expect(c.orders.openSession('off')).toBe(true);
  const [open] = opens(c.os);
  expect(open).toBeDefined();
  expect(open?.takeover).toBeUndefined();
  act(() => {
    c.os.emit({ type: 'error', id: open?.id, reason: 'SessionLimit' });
    c.timers.advance(0);
  });
  return c;
}

/** A session open in this tab, then taken over by another tab or device. */
function takenOver() {
  const c = clients();
  expect(c.orders.openSession('on')).toBe(true);
  c.os.emit(sessionInfo(3));
  render(
    <>
      <ReconnectBanner market={c.market} orders={c.orders} />
      <TicketPanel orders={c.orders} instrument={instrument} />
    </>,
  );
  act(() => {
    c.os.emit(sessionClosed(3, 'takenOver', 2));
  });
  return c;
}

describe('SessionLimit offers "Take over session"', () => {
  it('in place of "Close connection", saying what it does to the other tab', () => {
    const { orders } = refused();
    render(<TicketPanel orders={orders} instrument={instrument} />);
    const busy = screen.getByRole('status', { name: 'session busy' });
    expect(busy.textContent).toMatch(/^Session busy \(SessionLimit\): another session holds/);
    const button = screen.getByRole('button', { name: 'Take over session' });
    expect(button.getAttribute('title')).toBe(TAKE_OVER_NOTE);
    expect(TAKE_OVER_NOTE).toMatch(/other tab or device/);
    expect(TAKE_OVER_NOTE).toMatch(/cancel on disconnect is on, its open orders are cancelled/);
    expect(busy.parentElement?.textContent).toContain(TAKE_OVER_NOTE);
    expect(screen.queryByRole('button', { name: 'Close connection' })).toBeNull();
  });

  it('another busy reason keeps "Close connection" and no takeover', () => {
    const { orders, os, timers } = clients();
    orders.openSession('on');
    const [open] = opens(os);
    act(() => {
      os.emit({ type: 'error', id: open?.id, reason: 'IngressFull:hub' });
      timers.advance(0);
    });
    render(<TicketPanel orders={orders} instrument={instrument} />);
    expect(screen.getByRole('button', { name: 'Close connection' })).toBeTruthy();
    expect(screen.queryByRole('button', { name: 'Take over session' })).toBeNull();
  });

  it('the click opens with takeover on the next socket, whatever the busy wait', () => {
    const { orders, net, os, timers } = refused();
    render(<TicketPanel orders={orders} instrument={instrument} />);
    expect(orders.openRetryAt()).not.toBeNull();
    // The refusal reset the socket; the click comes before the new one is welcomed.
    fireEvent.click(screen.getByRole('button', { name: 'Take over session' }));
    expect(orders.openRetryAt()).toBeNull();
    const fresh = net.last();
    expect(fresh).not.toBe(os);
    act(() => {
      fresh.open();
      fresh.emit(welcome());
    });
    expect(opens(fresh)).toEqual([
      expect.objectContaining({ type: 'openSession', cod: 'off', takeover: true }),
    ]);
    act(() => {
      fresh.emit(sessionInfo(4, 'off'));
    });
    expect(orders.account.sessionState()).toBe('open');
    expect(screen.queryByRole('status', { name: 'session busy' })).toBeNull();
    expect(screen.getByRole('button', { name: SEND })).toBeTruthy();
    timers.advance(60_000);
    expect(opens(net.last())).toHaveLength(1);
  });

  it('on a welcomed socket it is sent at once, with the ticket COD', () => {
    const { orders, net, timers } = refused();
    const fresh = net.last();
    act(() => {
      fresh.open();
      fresh.emit(welcome());
      timers.advance(0);
    });
    expect(opens(fresh)).toHaveLength(0);
    expect(orders.takeOverSession('on')).toBe(true);
    expect(opens(fresh)).toEqual([
      expect.objectContaining({ type: 'openSession', cod: 'on', takeover: true }),
    ]);
    expect(orders.account.sessionState()).toBe('opening');
  });

  it('a plain Open never carries takeover', () => {
    const { orders, net, timers } = refused();
    act(() => {
      timers.advance(30_000);
    });
    const fresh = net.last();
    act(() => {
      fresh.open();
      fresh.emit(welcome());
    });
    expect(orders.openSession('on')).toBe(true);
    expect(opens(fresh)[0]?.takeover).toBeUndefined();
  });
});

describe('a session taken over by another tab or device', () => {
  it('says so in the ticket, with no reconnect banner and nothing reopened', () => {
    const { orders, os, net, timers } = takenOver();
    expect(orders.takenOver()).toBe(true);
    expect(orders.account.sessionState()).toBe('closed');
    expect(screen.getByRole('status', { name: 'session taken over' }).textContent).toBe(
      'Your order session was taken over by another tab or device. Open it here again to trade from this tab.',
    );
    expect(screen.queryByText(/closed by the reconnect/)).toBeNull();
    act(() => {
      timers.advance(120_000);
    });
    expect(net.last()).toBe(os);
    expect(opens(os)).toHaveLength(1);
    // The ticket offers the open, which is the user's to click.
    expect(screen.getByRole('button', { name: 'Reopen order session' })).toBeTruthy();
  });

  it('does not reopen at the next run change', () => {
    const { orders, net, timers } = takenOver();
    act(() => {
      orders.newRun('bbbb2222-0000');
      timers.advance(0);
    });
    const next = net.last();
    act(() => {
      next.open();
      next.emit(welcome('bbbb2222-0000'));
      orders.runLive('bbbb2222-0000');
      timers.advance(60_000);
    });
    expect(orders.resumePending()).toBe(false);
    expect(opens(next)).toHaveLength(0);
    expect(opens(net.last())).toHaveLength(0);
  });

  it('a socket lost after it does not bring the session back at a run change either', () => {
    const { orders, os, net, timers } = takenOver();
    act(() => {
      os.drop();
      timers.advance(60_000);
    });
    const again = net.last();
    act(() => {
      again.open();
      again.emit(welcome('bbbb2222-0000'));
      orders.runLive('bbbb2222-0000');
      timers.advance(60_000);
    });
    expect(opens(again)).toHaveLength(0);
  });

  it("the user's Open here clears it; that open is not a takeover", () => {
    const { orders, net, timers } = takenOver();
    fireEvent.click(screen.getByRole('button', { name: 'Reopen order session' }));
    expect(orders.takenOver()).toBe(false);
    expect(screen.queryByRole('status', { name: 'session taken over' })).toBeNull();
    // This socket's logon is spent: the open goes on a new one.
    act(() => {
      timers.advance(0);
    });
    const fresh = net.last();
    act(() => {
      fresh.open();
      fresh.emit(welcome());
    });
    const [open] = opens(fresh);
    expect(open?.takeover).toBeUndefined();
    // The other tab still holds it: the ticket offers the takeover again.
    act(() => {
      fresh.emit({ type: 'error', id: open?.id, reason: 'SessionLimit' });
      timers.advance(0);
    });
    expect(screen.getByRole('button', { name: 'Take over session' })).toBeTruthy();
  });

  it('a replayed takenOver report changes nothing', () => {
    const { orders, os } = clients();
    orders.openSession('on');
    os.emit(sessionInfo(5));
    os.emit({ ...sessionClosed(3, 'takenOver'), replayed: true });
    expect(orders.takenOver()).toBe(false);
    expect(orders.account.sessionState()).toBe('open');
  });
});

describe('the run change reopen never takes over', () => {
  it('opens without the flag and, on SessionLimit, leaves the takeover to the ticket', () => {
    const { orders, os, net, timers } = clients();
    orders.openSession('off');
    os.emit(sessionInfo(3, 'off'));
    render(<TicketPanel orders={orders} instrument={instrument} />);
    act(() => {
      orders.newRun('bbbb2222-0000');
      timers.advance(0);
    });
    const next = net.last();
    act(() => {
      next.open();
      next.emit(welcome('bbbb2222-0000'));
      orders.runLive('bbbb2222-0000');
    });
    const [open] = opens(next);
    expect(open).toMatchObject({ type: 'openSession', cod: 'off' });
    expect(open?.takeover).toBeUndefined();
    act(() => {
      next.emit({ type: 'error', id: open?.id, reason: 'SessionLimit' });
      timers.advance(120_000);
    });
    // No retry of its own, and never with the flag.
    for (const s of net.sockets) {
      expect(opens(s).every((o) => o.takeover === undefined)).toBe(true);
    }
    expect(screen.getByRole('button', { name: 'Take over session' })).toBeTruthy();
  });
});
