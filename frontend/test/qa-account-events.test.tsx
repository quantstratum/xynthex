// @vitest-environment jsdom
// QA batch 3: the ticket note after its order ends (18) and the account
// events Trade and Portfolio share (19).
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { OrdersClient } from '../src/client/orders';
import type { Instrument, MarketStore } from '../src/store/market';
import { formatSimTime, publishedFromWire } from '../src/units';
import { accountTimeline } from '../src/ui/Portfolio';
import { AccountEvents, TicketPanel } from '../src/ui/Trading';
import { FakeNet, FakeTimers, type FakeSocket, SEND } from './fake';

afterEach(cleanup);

// The order stream, as the client tests drive it.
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
const perp = {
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
  instrument: (id: number) => (id === 42 ? perp : undefined),
  mark: () => null,
  trades: () => [],
  subscribe: () => () => undefined,
  version: () => 0,
} as unknown as MarketStore;

function stream(simNow: bigint | null = null) {
  const net = new FakeNet();
  const orders = new OrdersClient({
    url: 'u',
    token: 't',
    socket: net.factory,
    timers: new FakeTimers(),
  });
  orders.account.setSimClock(() => simNow);
  orders.start();
  net.last().open();
  net.last().emit(welcome);
  const s: FakeSocket = net.last();
  return { orders, s };
}

describe('18: the ticket note follows its order', () => {
  it('an accepted order that is then cancelled says so', () => {
    const { orders, s } = stream();
    act(() => {
      orders.openSession('off');
      s.emit(sessionInfo);
    });
    render(<TicketPanel orders={orders} instrument={perp} />);
    fireEvent.change(screen.getByLabelText('price'), { target: { value: '1500' } });
    fireEvent.change(screen.getByLabelText('quantity'), { target: { value: '0.01' } });
    fireEvent.click(screen.getByRole('button', { name: SEND }));
    const sentOrder = (s.sent as { type: string; reqId?: string; clOrdId?: string }[]).find(
      (m) => m.type === 'newOrder',
    );
    const order = {
      orderId: '5001',
      clOrdId: sentOrder?.clOrdId ?? '1',
      instrument: 42,
      side: 'buy',
      cumQty: '0',
      cumCash: '0',
    };
    act(() => {
      s.emit({
        type: 'orderAccepted',
        ...stored(1),
        ...order,
        leaves: '1',
        status: 'new',
        reqRef: sentOrder?.reqId,
        reqSession: 3,
        limit: '3000',
      });
    });
    const note = () =>
      screen.getAllByRole('status').find((e) => /ClOrdId/.test(e.textContent))?.textContent;
    expect(note()).toMatch(/^Accepted \(ClOrdId \d+, session 3\)$/);
    act(() => {
      s.emit({
        type: 'orderDone',
        ...stored(2),
        ...order,
        leaves: '0',
        status: 'cancelled',
        terminal: 'cancelled',
        cancelReason: 'requested',
      });
    });
    expect(note()).toMatch(/^Accepted, then cancelled \(ClOrdId \d+, session 3\)$/);
  });
});

describe('19: Trade and Portfolio read the same account events', () => {
  it('the session row is in both, with the simulated time it opened at', () => {
    const at = BigInt(E);
    const { orders, s } = stream(at);
    act(() => {
      orders.openSession('off');
      s.emit(sessionInfo);
      orders.account.setReplaying(false);
    });
    render(<AccountEvents orders={orders} market={market} />);
    const region = screen.getByRole('region', { name: 'account events' });
    expect(region.textContent).not.toMatch(/No account events yet/);
    const row = [...region.querySelectorAll('li')].find((li) => /Session/.test(li.textContent));
    expect(row?.textContent).toContain(formatSimTime(at).slice(11, 19));
    expect(row?.textContent).toContain('session 3 · acct 7 · COD off');
    // Portfolio's list is the same rows: both render this one list (QA 79).
    const portfolio = accountTimeline(orders, market);
    expect(portfolio.map((e) => [e.kind, e.t, e.detail])).toEqual([
      ['Session', at, 'session 3 · acct 7 · COD off'],
    ]);
  });

  it('a session opened before the market had a time takes the one at the next message (QA N124)', () => {
    let now: bigint | null = null;
    const { orders, s } = stream();
    orders.account.setSimClock(() => now);
    act(() => {
      orders.openSession('off');
      s.emit(sessionInfo);
    });
    now = 5_000_000_000n;
    // A message after the open dates it, with no view asking.
    act(() => {
      s.emit({
        type: 'orderAccepted',
        ...stored(1),
        orderId: '5001',
        clOrdId: '1',
        instrument: 42,
        side: 'buy',
        cumQty: '0',
        cumCash: '0',
        leaves: '1',
        status: 'new',
        limit: '3000',
        reqRef: '1',
        reqSession: 3,
      });
    });
    now = 9_000_000_000n;
    expect(orders.account.sessionOpenedAt()).toBe(5_000_000_000n);
    expect(orders.account.sessionOpenedAt()).toBe(5_000_000_000n);
    act(() => {
      s.drop();
    });
    expect(orders.account.sessionOpenedAt()).toBeNull();
  });
});
