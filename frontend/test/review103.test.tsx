// @vitest-environment jsdom
// The !103 review: O1 to O9 and the request vectors, one test each.
import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { OrdersClient } from '../src/client/orders';
import { SEEN_KEPT, SEEN_SLACK } from '../src/store/account';
import type { Instrument, MarketStore } from '../src/store/market';
import { publishedFromWire } from '../src/units';
import { Collateral, OpenOrders, Positions, TicketPanel } from '../src/ui/Trading';
import { FakeNet, FakeTimers, type FakeSocket, SEND } from './fake';

/** TIF and the COD choice are under the ticket's More (QA 57): open them. */
function moreOptions() {
  const more = screen.queryByRole('button', { name: /^More options/ });
  if (more !== null) fireEvent.click(more);
}

afterEach(cleanup);

const E = '1806048000000000000';
const welcome = (runId = 'r') => ({
  type: 'welcome',
  protocol: 1,
  feed: 1,
  heartbeatMs: 1000,
  account: 7,
  runId,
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
  leaves: '10',
  cumQty: '0',
  status: 'new',
  ...extra,
});
const sessionInfo = {
  type: 'sessionInfo',
  session: 3,
  account: 7,
  cod: 'off',
  cashDecimals: 6,
  xyzQuantum: '0.001',
};
const sent = (s: FakeSocket) => s.sent as { type: string; [k: string]: unknown }[];

function setup() {
  const net = new FakeNet();
  const timers = new FakeTimers();
  const orders = new OrdersClient({ url: 'u', token: 't', socket: net.factory, timers });
  orders.start();
  net.last().open();
  net.last().emit(welcome());
  return { net, timers, orders, s: net.last(), account: orders.account };
}

function open(s: FakeSocket, orders: OrdersClient) {
  orders.openSession('off');
  s.emit(sessionInfo);
}

describe('O1: a welcome from another run resets the account', () => {
  it("drops the old run, accepts the new run's reports and collateral", () => {
    const { net, timers, s, orders, account } = setup();
    open(s, orders);
    s.emit({
      type: 'collateral',
      seq: '900',
      t: E,
      cash: '5',
      xyz: '0',
      equity: '5',
      collateral: '5',
      im: '0',
      mm: '0',
    });
    s.emit({
      type: 'orderRejected',
      ...stored(1),
      ...asOf({ orderId: '0' }),
      reqRef: '1',
      reqSession: 3,
      reason: 'RateLimited',
      subCode: 0,
      text: '',
    });
    s.drop();
    timers.advance(30_000);
    net.last().open();
    net.last().emit(welcome('another'));
    expect(account.rejectionList()).toEqual([]);
    expect(account.collateralView()).toBeNull();
    expect(account.sessionState()).toBe('none');
    net.last().emit({
      type: 'collateral',
      seq: '3',
      t: E,
      cash: '1',
      xyz: '0',
      equity: '1',
      collateral: '1',
      im: '0',
      mm: '0',
    });
    expect(account.collateralView()?.seq).toBe(3n);
    net.last().emit({
      type: 'orderRejected',
      ...stored(1),
      ...asOf({ orderId: '0' }),
      reqRef: '1',
      reqSession: 3,
      reason: 'ZeroPrice',
      subCode: 0,
      text: '',
    });
    expect(account.rejectionList()[0]?.reason).toBe('ZeroPrice');
  });
});

describe('O2: the account view is the state; replayed reports never overwrite it', () => {
  it('a replayed old fill does not list a filled order as open', () => {
    const { s, account } = setup();
    s.emit(openOrder(10));
    s.emit(openOrder(20, { leaves: '0', cumQty: '10', status: 'filled' }));
    s.emit({
      type: 'fill',
      ...stored(4, { replayed: true }),
      ...asOf({ cumQty: '4', leaves: '6', status: 'partiallyFilled' }),
      tradeId: '1',
      liquidity: 'maker',
      price: '3001',
      qty: '4',
    });
    s.emit(openOrder(15, { leaves: '6', status: 'partiallyFilled' }));
    expect(account.openOrders()).toEqual([]);
  });

  it('an old ADL report does not move a position back', () => {
    const { s, account } = setup();
    s.emit({ type: 'position', seq: '30', t: E, instrument: 43, lots: '0' });
    s.emit({
      type: 'adlClose',
      ...stored(5, { session: 0, replayed: true }),
      instrument: 43,
      side: 'sell',
      lots: '3',
      position: '-7',
      cash: '-1',
      atMark: true,
    });
    s.emit({ type: 'position', seq: '20', t: E, instrument: 43, lots: '-7' });
    expect(account.positionList()).toEqual([{ instrument: 43, lots: 0n }]);
  });

  it('"started" after "ended" (by seq) is ignored', () => {
    const { s, account } = setup();
    s.emit({
      type: 'liquidationStatus',
      ...stored(9, { session: 0 }),
      state: 'ended',
      outcome: 'recovered',
    });
    s.emit({
      type: 'liquidationStatus',
      ...stored(8, { session: 0, replayed: true }),
      state: 'started',
      outcome: 'none',
    });
    expect(account.liquidationView()).toMatchObject({ state: 'ended', outcome: 'recovered' });
  });
});

describe('O3, O7: one pending request per control', () => {
  it('Send is disabled from the click until the answer; a lost connection marks it not confirmed', () => {
    const { s, orders } = setup();
    open(s, orders);
    const t = {
      instrument: 42,
      side: 'buy' as const,
      ordType: 'limit' as const,
      price: 1n as never,
      qty: 1n as never,
      tif: 'gtc' as const,
    };
    const first = orders.newOrder(t);
    expect(first).not.toBeNull();
    expect(orders.newOrder(t)).toBeNull();
    expect(sent(s).filter((m) => m.type === 'newOrder').length).toBe(1);
    s.emit({
      type: 'orderAccepted',
      ...stored(1),
      ...asOf(),
      reqRef: first,
      reqSession: 3,
      limit: '1',
    });
    expect(orders.request(first ?? '')?.state).toBe('accepted');
    const second = orders.newOrder(t);
    s.drop();
    expect(orders.request(second ?? '')?.state).toBe('unconfirmed');
    expect(sent(s).filter((m) => m.type === 'newOrder').length).toBe(2);
  });

  it('a cancel per order at a time; openSession while one is unanswered is refused', () => {
    const { s, orders } = setup();
    expect(orders.openSession('on')).toBe(true);
    expect(orders.openSession('on')).toBe(false);
    s.emit(sessionInfo);
    expect(orders.cancel(4000n)).not.toBeNull();
    expect(orders.cancel(4000n)).toBeNull();
    s.emit({
      type: 'orderDone',
      ...stored(2),
      ...asOf({ orderId: '4000', leaves: '0', status: 'cancelled' }),
      terminal: 'cancelled',
      cancelReason: 'requested',
    });
    expect(orders.cancel(4000n)).not.toBeNull();
  });

  it('an edge reject is matched to its request by reqRef', () => {
    const { s, orders } = setup();
    open(s, orders);
    const reqId = orders.newOrder({
      instrument: 42,
      side: 'sell',
      ordType: 'market',
      price: 0n as never,
      qty: 1n as never,
      tif: 'ioc',
    });
    s.emit({
      type: 'edgeReject',
      refTemplate: 'newOrder',
      reqRef: reqId,
      clOrdId: '1',
      orderId: '0',
      reason: 'InvalidPrice',
      text: '',
    });
    expect(orders.request(reqId ?? '')).toMatchObject({
      state: 'rejected',
      reason: 'InvalidPrice',
    });
  });
});

describe('O4, O5, O8: recovery', () => {
  it('replayed rejections are marked and keep their time', () => {
    const { s, orders, account } = setup();
    open(s, orders);
    s.emit({
      type: 'orderRejected',
      ...stored(1, { replayed: true }),
      ...asOf({ orderId: '0' }),
      reqRef: '1',
      reqSession: 2,
      reason: 'RateLimited',
      subCode: 0,
      text: '',
    });
    expect(account.rejectionList()[0]).toMatchObject({ replayed: true, t: BigInt(E) });
  });

  it('a gap of five million moves the floor at once, and the dedupe set stays bounded', () => {
    const { s, orders, account } = setup();
    open(s, orders);
    const started = performance.now();
    s.emit({ type: 'replayGap', oldest: '5000001' });
    expect(performance.now() - started).toBeLessThan(200);
    expect(account.replayFrom()).toBe(5_000_001n);
    // Every other report is missing, so the set fills up. A cut sorts it
    // whole, so there is one for the lot, not one for each report.
    const over = SEEN_SLACK + 1;
    for (let i = 0; i < SEEN_KEPT + over; i += 1) {
      s.emit({
        type: 'orderDone',
        ...stored(5_000_003 + 2 * i),
        ...asOf(),
        terminal: 'filled',
        cancelReason: null,
      });
      if (i === SEEN_KEPT + SEEN_SLACK - 1) expect(account.replayFrom()).toBe(5_000_001n);
    }
    // The lowest are forgotten, down to SEEN_KEPT: the floor is on the last of them.
    expect(account.replayFrom()).toBe(5_000_003n + 2n * BigInt(over - 1) + 1n);
  });

  it('a replayComplete that does not advance stops recovery and shows a fault', () => {
    const { s, orders, account } = setup();
    open(s, orders);
    s.emit({ type: 'replayComplete', through: '1000', latest: '5000' });
    s.emit({ type: 'replayComplete', through: '1000', latest: '5000' });
    expect(sent(s).filter((m) => m.type === 'reportReplayRequest').length).toBe(2);
    expect(account.recoveryFault()).toMatch(/recovery stopped/);
    expect(account.isReplaying()).toBe(false);
  });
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
  // The position row reads the mark (XM8-02): the stub has none.
  mark: () => null,
  subscribe: () => () => undefined,
  version: () => 0,
} as unknown as MarketStore;

describe('O6, O9: the UI does what it shows', () => {
  it('Cancel sends a cancel of that order, guarded by the session', () => {
    const { s, orders } = setup();
    act(() => {
      s.emit(openOrder(10));
    });
    render(<OpenOrders orders={orders} market={market} />);
    const button = screen.getByLabelText<HTMLButtonElement>('cancel 5001');
    expect(button.disabled).toBe(true);
    act(() => {
      open(s, orders);
    });
    fireEvent.click(screen.getByLabelText('cancel 5001'));
    expect(sent(s).at(-1)).toMatchObject({ type: 'cancelOrder', by: 'orderId', orderId: '5001' });
    expect(screen.getByLabelText<HTMLButtonElement>('cancel 5001').disabled).toBe(true);
  });

  it('positions and collateral render their values', () => {
    const { s, orders } = setup();
    act(() => {
      s.emit({ type: 'position', seq: '3', t: E, instrument: 42, lots: '-150' });
      s.emit({
        type: 'collateral',
        seq: '3',
        t: E,
        cash: '1234567',
        xyz: '2000',
        equity: '1',
        collateral: '1',
        im: '0',
        mm: '0',
      });
    });
    render(
      <>
        <Positions orders={orders} market={market} />
        <Collateral orders={orders} xyzQuantum={publishedFromWire('0.001')} />
      </>,
    );
    // A short size is unsigned beside its SHORT badge.
    expect(screen.getByText('1.50')).toBeTruthy();
    // Money at 2 decimals on screen; the exact amount is the title.
    expect(screen.getByText('1.23 USDC').getAttribute('title')).toBe('1.234567');
    expect(screen.getByText('2.000 XYZ')).toBeTruthy();
  });

  it('the ticket sends the side chosen; Open passes the cancel on disconnect choice', () => {
    const { s, orders } = setup();
    render(<TicketPanel orders={orders} instrument={instrument} />);
    moreOptions();
    // The ticket's (the Stop tab's copy is under it, hidden).
    const ticket = within(screen.getByRole('form', { name: 'order ticket' }));
    fireEvent.click(ticket.getByLabelText(/Cancel on disconnect/));
    fireEvent.click(screen.getByText('Open order session'));
    expect(sent(s).at(-1)).toMatchObject({ type: 'openSession', cod: 'off' });
    act(() => {
      s.emit(sessionInfo);
    });
    fireEvent.click(screen.getByText('Sell / Short'));
    fireEvent.change(screen.getByLabelText('price'), { target: { value: '1500' } });
    fireEvent.change(screen.getByLabelText('quantity'), { target: { value: '0.01' } });
    fireEvent.click(screen.getByRole('button', { name: SEND }));
    expect(sent(s).at(-1)).toMatchObject({
      type: 'newOrder',
      side: 'sell',
      price: '3000',
      qty: '1',
    });
    expect(screen.getByRole<HTMLButtonElement>('button', { name: SEND }).disabled).toBe(true);
  });

  it('the ticket keyed by instrument clears its text on a change', () => {
    const { orders } = setup();
    const { rerender } = render(<TicketPanel key={42} orders={orders} instrument={instrument} />);
    fireEvent.change(screen.getByLabelText('price'), { target: { value: '7' } });
    rerender(<TicketPanel key={43} orders={orders} instrument={{ ...instrument, id: 43 }} />);
    expect(screen.getByLabelText<HTMLInputElement>('price').value).toBe('');
  });
});
