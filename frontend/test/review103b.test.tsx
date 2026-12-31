// @vitest-environment jsdom
// The !103 re-review: P1 to P3, P5, P7 to P9, and the three mutations
// that survived (cancel without the session guard, StreamNote's
// disconnected note, the reqSession check).
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { NO_ANSWER_MS, OrdersClient } from '../src/client/orders';
import { SEEN_KEPT, SEEN_SLACK } from '../src/store/account';
import type { Instrument, MarketStore } from '../src/store/market';
import { publishedFromWire } from '../src/units';
import { OpenOrders, Positions, TicketPanel } from '../src/ui/Trading';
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
const ticket = {
  instrument: 42,
  side: 'buy' as const,
  ordType: 'limit' as const,
  price: 1n as never,
  qty: 1n as never,
  tif: 'gtc' as const,
};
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

describe('P1: a request never answered on its session does not block the ticket', () => {
  it('the session closes with the connection kept: pending becomes unconfirmed, a new session can send', () => {
    const { net, timers, s, orders } = setup();
    open(s, orders);
    const reqId = orders.newOrder(ticket);
    s.emit({ type: 'sessionClosed', ...stored(1), closeReason: 'operator', cancelled: 0 });
    expect(orders.request(reqId ?? '')?.state).toBe('unconfirmed');
    // This socket's one logon is spent (QA 29): the reopen goes on a new one.
    orders.openSession('off');
    timers.advance(0);
    const fresh = net.last();
    fresh.open();
    fresh.emit(welcome);
    fresh.emit(info(4));
    expect(orders.newOrder(ticket)).not.toBeNull();
    expect(sent(fresh).at(-1)?.type).toBe('newOrder');
  });

  it('after the wait the ticket offers Dismiss, which frees Send and resends nothing', () => {
    const { s, timers, orders } = setup();
    open(s, orders);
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
    render(<TicketPanel orders={orders} instrument={instrument} />);
    fireEvent.change(screen.getByLabelText('price'), { target: { value: '1500' } });
    fireEvent.change(screen.getByLabelText('quantity'), { target: { value: '0.01' } });
    fireEvent.click(screen.getByRole('button', { name: SEND }));
    expect(screen.getByRole<HTMLButtonElement>('button', { name: SEND }).disabled).toBe(true);
    expect(screen.queryByText('Dismiss')).toBeNull();
    act(() => {
      // Keep the connection alive (heartbeats) while the answer does not come.
      for (let waited = 0; waited < NO_ANSWER_MS; waited += 2000) {
        timers.advance(2000);
        s.emit({ type: 'heartbeat', feedSeq: '1', releaseT: '1' });
      }
    });
    expect(orders.connectionState()).toBe('open');
    // The UI re-reads the clock on its tick; force one render.
    fireEvent.change(screen.getByLabelText('price'), { target: { value: '1500.5' } });
    fireEvent.click(screen.getByText('Dismiss'));
    expect(screen.getByRole<HTMLButtonElement>('button', { name: SEND }).disabled).toBe(false);
    expect(screen.getByRole('status').textContent).toMatch(
      /^Not confirmed: .*\(ClOrdId 1, session 3\)$/,
    );
    expect(sent(s).filter((m) => m.type === 'newOrder').length).toBe(1);
  });
});

describe('P2: a replayed answer resolves an unconfirmed request', () => {
  it('order pending, connection lost, new session: the replayed orderAccepted resolves it', () => {
    const { net, timers, s, orders } = setup();
    open(s, orders);
    const reqId = orders.newOrder(ticket) ?? '';
    s.drop();
    expect(orders.request(reqId)?.state).toBe('unconfirmed');
    timers.advance(30_000);
    net.last().open();
    net.last().emit(welcome);
    open(net.last(), orders, 4);
    net.last().emit({
      type: 'orderAccepted',
      ...stored(1, { replayed: true }),
      ...asOf(),
      reqRef: reqId,
      reqSession: 3,
      limit: '1',
    });
    expect(orders.request(reqId)?.state).toBe('accepted');
  });

  it('an answer naming another session does not resolve it (the reqSession check)', () => {
    const { s, orders } = setup();
    open(s, orders);
    const reqId = orders.newOrder(ticket) ?? '';
    s.emit({
      type: 'orderAccepted',
      ...stored(1),
      ...asOf(),
      reqRef: reqId,
      reqSession: 9,
      limit: '1',
    });
    expect(orders.request(reqId)?.state).toBe('pending');
  });
});

describe('P3: the bounded seen-set raises the gap when it jumps over unseen positions', () => {
  it('a hole under SEEN_KEPT live reports is shown as a gap', () => {
    const { s, orders, account } = setup();
    open(s, orders);
    s.emit({ type: 'replayComplete', through: '0', latest: '0' });
    for (let i = 0; i <= SEEN_KEPT + SEEN_SLACK; i += 1) {
      s.emit({
        type: 'orderDone',
        ...stored(3 + i),
        ...asOf(),
        terminal: 'filled',
        cancelReason: null,
      });
    }
    expect(account.replayGap()).not.toBeNull();
  });
});

describe('P5: a cancel whose order ended for another reason', () => {
  it('is "ended", and the cancel reject that follows attaches to it', () => {
    const { s, orders, account } = setup();
    open(s, orders);
    const reqId = orders.cancel(5001n) ?? '';
    s.emit({
      type: 'orderDone',
      ...stored(1),
      ...asOf({ leaves: '0', status: 'filled', cumQty: '10' }),
      terminal: 'filled',
      cancelReason: null,
    });
    expect(orders.request(reqId)?.state).toBe('ended');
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
    expect(account.rejectionList()).toEqual([]);
  });
});

describe('P7, P8, P9', () => {
  it('a view update older than the snapshot does not add an order', () => {
    const { s, account } = setup();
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
      seq: '40',
      t: E,
      orderId: '7',
      clOrdId: '1',
      session: 2,
      instrument: 42,
      side: 'buy',
      price: '1',
      leaves: '1',
      cumQty: '0',
      status: 'new',
    });
    expect(account.openOrders()).toEqual([]);
  });

  it('the snapshot carries the liquidation status (P6)', () => {
    const { s, account } = setup();
    s.emit({
      type: 'accountSnapshot',
      id: 1,
      seq: '50',
      t: E,
      orders: [],
      positions: [],
      collateral: null,
      liquidation: { state: 'started', outcome: 'none', seq: '49', t: E },
    });
    expect(account.liquidationView()).toMatchObject({ state: 'started', seq: 49n });
  });

  it('fills are listed by acctSeq, not by arrival', () => {
    const { s, orders, account } = setup();
    open(s, orders);
    const fill = (n: number) => ({
      type: 'fill',
      ...stored(n),
      ...asOf(),
      tradeId: String(n),
      liquidity: 'maker',
      price: '1',
      qty: '1',
    });
    s.emit(fill(5));
    s.emit(fill(3));
    s.emit(fill(4));
    expect(account.fillList().map((f) => f.acctSeq)).toEqual([5n, 4n, 3n]);
  });

  it('an edge reject of the replay request ends recovery with a fault', () => {
    const { s, orders, account } = setup();
    open(s, orders);
    const replay = sent(s).find((m) => m.type === 'reportReplayRequest');
    s.emit({
      type: 'edgeReject',
      refTemplate: 'reportReplayRequest',
      reqRef: replay?.['reqId'],
      clOrdId: '0',
      orderId: '0',
      reason: 'IngressFull',
      text: '',
    });
    expect(account.isReplaying()).toBe(false);
    expect(account.recoveryFault()).toMatch(/IngressFull/);
  });
});

const market = {
  instrument: () => undefined,
  // The position row reads the mark (XM8-02): the stub has none.
  mark: () => null,
  subscribe: () => () => undefined,
  version: () => 0,
} as unknown as MarketStore;

describe('the surviving mutations', () => {
  it('cancel without a session sends nothing', () => {
    const { s, orders } = setup();
    expect(orders.cancel(5001n)).toBeNull();
    expect(sent(s).some((m) => m.type === 'cancelOrder')).toBe(false);
  });

  it('a lost orders connection shows the disconnected note on the panels', () => {
    const { s, orders } = setup();
    render(
      <>
        <OpenOrders orders={orders} market={market} />
        <Positions orders={orders} market={market} />
      </>,
    );
    expect(screen.queryAllByText('Disconnected: last known values, not live')).toHaveLength(0);
    act(() => {
      s.drop();
    });
    expect(screen.getAllByText('Disconnected: last known values, not live')).toHaveLength(2);
  });
});
