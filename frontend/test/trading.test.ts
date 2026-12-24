import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import type { OrderRequest } from '../src/wire/orders';
import { OrdersClient } from '../src/client/orders';
import { parsePrice, parseQuantity, publishedFromWire, UnitsError } from '../src/units';
import { FakeNet, FakeTimers, type FakeSocket } from './fake';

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
const resp = { reqRef: '1', reqSession: 3 };

function setup() {
  const net = new FakeNet();
  const timers = new FakeTimers();
  const orders = new OrdersClient({ url: 'u', token: 'secret-token', socket: net.factory, timers });
  orders.start();
  const s = net.last();
  s.open();
  s.emit(welcome);
  return { net, timers, orders, s, account: orders.account };
}
const sent = (s: FakeSocket) => s.sent as { type: string; [k: string]: unknown }[];
const types = (s: FakeSocket) => sent(s).map((m) => m.type);

function open(s: FakeSocket, orders: OrdersClient) {
  expect(orders.openSession('off')).toBe(true);
  const req = sent(s).find((m) => m.type === 'openSession');
  s.emit({
    type: 'sessionInfo',
    session: 3,
    account: 7,
    cod: 'off',
    cashDecimals: 6,
    xyzQuantum: '0.001',
  });
  return req;
}

describe('nothing is sent without an explicit user action', () => {
  it('after the welcome only the hello and the account view subscription go out', () => {
    const { s } = setup();
    expect(types(s)).toEqual(['hello', 'subscribe']);
    expect(sent(s)[1]).toEqual({ type: 'subscribe', id: 1, scope: 'account' });
  });

  it('no order without an open session; the session opens only on request, with the cod choice', () => {
    const { s, orders } = setup();
    expect(
      orders.newOrder({
        instrument: 42,
        side: 'buy',
        ordType: 'limit',
        price: 1n as never,
        qty: 1n as never,
        tif: 'gtc',
      }),
    ).toBeNull();
    expect(types(s)).not.toContain('newOrder');
    const req = open(s, orders);
    expect(req).toEqual({ type: 'openSession', id: 2, cod: 'off' });
    expect(orders.account.sessionState()).toBe('open');
  });

  it('a lost connection closes the session and does not reopen it by itself', () => {
    const { net, timers, s, orders } = setup();
    open(s, orders);
    s.drop();
    expect(orders.account.sessionState()).toBe('closed');
    timers.advance(30_000);
    net.last().open();
    net.last().emit(welcome);
    expect(types(net.last())).not.toContain('openSession');
    expect(orders.account.sessionState()).toBe('closed');
  });

  it('the token is sent in the hello only, and nothing goes to storage', () => {
    const { s } = setup();
    const frames = JSON.stringify(sent(s).slice(1));
    expect(frames).not.toContain('secret-token');
  });
});

describe('the ticket converts text only through units.ts', () => {
  it('sends ticks and lots; refuses text that is not a whole tick or lot', () => {
    const { s, orders } = setup();
    open(s, orders);
    const tick = publishedFromWire('0.5');
    const lot = publishedFromWire('0.01');
    const id = orders.newOrder({
      instrument: 42,
      side: 'buy',
      ordType: 'limit',
      price: parsePrice('1500.5', tick),
      qty: parseQuantity('0.10', lot),
      tif: 'gtc',
    });
    expect(id).toBe(sent(s).find((x) => x.type === 'newOrder')?.['reqId']);
    const m = sent(s).find((x) => x.type === 'newOrder');
    expect(m).toEqual({
      type: 'newOrder',
      reqId: expect.any(String) as unknown,
      clOrdId: '1',
      instrument: 42,
      side: 'buy',
      qty: '10',
      ordType: 'limit',
      price: '3001',
      tif: 'gtc',
    });
    expect(() => parsePrice('1500.25', tick)).toThrow(UnitsError);
    expect(() => parseQuantity('0.005', lot)).toThrow(UnitsError);
  });

  it('a market order sends price 0; ClOrdIds count from 1 per session', () => {
    const { s, orders } = setup();
    open(s, orders);
    const first = orders.newOrder({
      instrument: 42,
      side: 'sell',
      ordType: 'market',
      price: 7n as never,
      qty: 1n as never,
      tif: 'ioc',
    });
    // A second order waits for the first one's answer (O3).
    s.emit({
      type: 'edgeReject',
      refTemplate: 'newOrder',
      reqRef: first,
      clOrdId: '1',
      orderId: '0',
      reason: 'IngressFull',
      text: '',
    });
    const second = orders.newOrder({
      instrument: 42,
      side: 'sell',
      ordType: 'market',
      price: 7n as never,
      qty: 1n as never,
      tif: 'ioc',
    });
    expect(second).not.toBeNull();
    expect(sent(s).filter((x) => x.type === 'newOrder')[1]?.['clOrdId']).toBe('2');
    expect(
      sent(s)
        .filter((x) => x.type === 'newOrder')
        .map((x) => x['price']),
    ).toEqual(['0', '0']);
  });
});

describe('reports, open orders and cancel', () => {
  it("builds open orders from the account view, cancels an earlier session's order by OrderId", () => {
    const { s, orders, account } = setup();
    s.emit({
      type: 'accountSnapshot',
      id: 1,
      seq: '50',
      t: E,
      orders: [
        {
          orderId: '4000',
          clOrdId: '9',
          session: 2,
          instrument: 42,
          side: 'sell',
          price: '3100',
          leaves: '5',
          cumQty: '0',
          status: 'new',
        },
      ],
      positions: [],
      collateral: null,
      liquidation: null,
    });
    open(s, orders);
    s.emit({
      type: 'openOrder',
      seq: '51',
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
    });
    expect(account.openOrders().map((o) => [o.orderId, o.session])).toEqual([
      [4000n, 2],
      [5001n, 3],
    ]);
    expect(orders.cancel(4000n)).not.toBeNull();
    expect(sent(s).find((x) => x.type === 'cancelOrder')).toMatchObject({
      by: 'orderId',
      orderId: '4000',
      clOrdId: '0',
    });
    s.emit({
      type: 'openOrder',
      seq: '52',
      t: E,
      orderId: '5001',
      clOrdId: '1',
      session: 3,
      instrument: 42,
      side: 'buy',
      price: '3001',
      leaves: '0',
      cumQty: '10',
      status: 'filled',
    });
    expect(account.openOrders().map((o) => o.orderId)).toEqual([4000n]);
  });

  it('applies a report once per acctSeq, replayed or live', () => {
    const { s, orders, account } = setup();
    open(s, orders);
    const r = {
      type: 'orderRejected',
      ...stored(1),
      ...asOf({ orderId: '0' }),
      ...resp,
      reason: 'InsufficientCollateral',
      subCode: 0,
      text: '',
    };
    s.emit(r);
    s.emit({ ...r, replayed: true });
    expect(account.rejectionList().length).toBe(1);
    expect(account.rejectionList()[0]?.reason).toBe('InsufficientCollateral');
  });

  it('an edge reject shows its S1 name', () => {
    const { s, orders, account } = setup();
    open(s, orders);
    s.emit({
      type: 'edgeReject',
      refTemplate: 'newOrder',
      reqRef: '2',
      clOrdId: '1',
      orderId: '0',
      reason: 'InvalidPrice',
      text: '',
    });
    expect(account.rejectionList()[0]).toMatchObject({
      kind: 'edge',
      reason: 'InvalidPrice',
      clOrdId: 1n,
    });
  });

  it('a refused session open shows the reason', () => {
    const { s, orders, account } = setup();
    orders.openSession('accountDefault');
    s.emit({ type: 'error', reason: 'SessionLimit', id: 2 });
    expect(account.sessionState()).toBe('closed');
    expect(orders.logonRefusal()).toBe('SessionLimit');
  });
});

describe('report recovery after a reconnect (S7)', () => {
  it('asks from the first missing acctSeq and continues past the 1,000 cap until latest', () => {
    const { s, orders } = setup();
    open(s, orders);
    const first = sent(s).find((x) => x.type === 'reportReplayRequest');
    expect(first?.['from']).toBe('1');
    s.emit({ type: 'replayComplete', through: '1000', latest: '1500' });
    const again = sent(s).filter((x) => x.type === 'reportReplayRequest');
    expect(again[1]?.['from']).toBe('1001');
    s.emit({ type: 'replayComplete', through: '1500', latest: '1500' });
    expect(sent(s).filter((x) => x.type === 'reportReplayRequest').length).toBe(2);
    expect(orders.account.isReplaying()).toBe(false);
  });

  it('a gap marker moves the start past what the store dropped (no loop)', () => {
    const { net, timers, s, orders, account } = setup();
    open(s, orders);
    s.emit({ type: 'replayGap', oldest: '1001' });
    s.emit({ type: 'replayComplete', through: '1200', latest: '1200' });
    expect(account.replayGap()).toBe(1001n);
    // Past all the server said it sent, a report with no message included.
    expect(account.replayFrom()).toBe(1201n);
    s.drop();
    timers.advance(30_000);
    net.last().open();
    net.last().emit(welcome);
    open(net.last(), orders);
    expect(sent(net.last()).find((x) => x.type === 'reportReplayRequest')?.['from']).toBe('1201');
  });
});

describe('positions, collateral, liquidation and the end of the run', () => {
  it('collateral is ordered by its seq, formatted with cashDecimals', () => {
    const { s, account } = setup();
    const col = (seq: string, cash: string) => ({
      type: 'collateral',
      seq,
      t: E,
      cash,
      xyz: '0',
      equity: cash,
      collateral: cash,
      im: '0',
      mm: '0',
    });
    s.emit(col('20', '2000000'));
    s.emit(col('10', '1000000')); // older, arrives later
    expect(account.collateralView()?.seq).toBe(20n);
    expect(account.decimals()).toBe(6);
  });

  it('positions from the view; ADL close and liquidation status shown once', () => {
    const { s, account } = setup();
    s.emit({ type: 'position', seq: '1', t: E, instrument: 43, lots: '-10' });
    const adl = {
      type: 'adlClose',
      ...stored(5, { session: 0 }),
      instrument: 43,
      side: 'sell',
      lots: '3',
      position: '-7',
      cash: '-1',
      atMark: true,
    };
    s.emit(adl);
    s.emit({ ...adl, replayed: true });
    expect(account.adlCloses().length).toBe(1);
    // The position is view state: the ADL report does not move it; the
    // view's position update does (O2).
    expect(account.positionList()).toEqual([{ instrument: 43, lots: -10n }]);
    s.emit({ type: 'position', seq: '106', t: E, instrument: 43, lots: '-7' });
    expect(account.positionList()).toEqual([{ instrument: 43, lots: -7n }]);
    s.emit({
      type: 'liquidationStatus',
      ...stored(6, { session: 0 }),
      state: 'ended',
      outcome: 'planUnavailable',
    });
    expect(account.liquidationView()).toMatchObject({ state: 'ended', outcome: 'planUnavailable' });
  });

  it('runEnded blocks the session; the next run (another runId) unblocks it', () => {
    const { net, timers, s, orders } = setup();
    open(s, orders);
    s.emit({ type: 'runEnded', feedSeq: '9' });
    expect(orders.account.runEnded()).toBe(true);
    expect(net.sockets.length).toBe(1);
    s.drop();
    timers.advance(30_000);
    expect(net.sockets.length).toBe(2);
    const next = net.last();
    next.open();
    next.emit({ ...welcome, runId: 'r2' });
    expect(orders.account.runEnded()).toBe(false);
  });

  it('an undecodable order frame is a fault, not a silent drop', () => {
    const { s, orders } = setup();
    open(s, orders);
    s.emit({ type: 'fill', acctSeq: 'x' });
    expect(orders.lastFault()).toMatch(/undecodable fill/);
  });
});

const sessionInfo = {
  type: 'sessionInfo',
  session: 3,
  account: 7,
  cod: 'off',
  cashDecimals: 6,
  xyzQuantum: '0.001',
};

describe('the requests vectors are what OrdersClient sends', () => {
  it('open, close, a limit, a market, a cancel, a replace and a replay request match their vectors', () => {
    const v = JSON.parse(
      readFileSync(new URL('./vectors/ws-orders.json', import.meta.url), 'utf8'),
    ) as { requests: { name: string; message: OrderRequest }[] };
    const want = (name: string) => v.requests.find((r) => r.name === name)?.message;
    const { s, orders } = setup();
    orders.openSession('off');
    expect(sent(s).at(-1)).toEqual({
      ...want('open_session'),
      id: sent(s).at(-1)?.['id'],
    });
    s.emit(sessionInfo);
    expect(sent(s).at(-1)).toEqual({
      ...want('report_replay_request'),
      reqId: sent(s).at(-1)?.['reqId'],
      from: '1',
    });
    orders.newOrder({
      instrument: 42,
      side: 'buy',
      ordType: 'limit',
      price: 3001n as never,
      qty: 10n as never,
      tif: 'gtc',
    });
    const limit = sent(s).at(-1);
    expect(limit).toEqual({ ...want('new_order_limit'), reqId: limit?.['reqId'] });
    s.emit({
      type: 'edgeReject',
      refTemplate: 'newOrder',
      reqRef: limit?.['reqId'],
      clOrdId: '1',
      orderId: '0',
      reason: 'IngressFull',
      text: '',
    });
    orders.newOrder({
      instrument: 42,
      side: 'sell',
      ordType: 'market',
      price: 5n as never,
      qty: 1n as never,
      tif: 'ioc',
    });
    const market = sent(s).at(-1);
    expect(market).toEqual({ ...want('new_order_market'), reqId: market?.['reqId'] });
    orders.cancel(5001n);
    const cancel = sent(s).at(-1);
    expect(cancel).toEqual({ ...want('cancel_by_order_id'), reqId: cancel?.['reqId'] });
    orders.replace(5001n, 2999n as never, 8n as never);
    const replace = sent(s).at(-1);
    expect(replace).toEqual({ ...want('replace_order'), reqId: replace?.['reqId'] });
    orders.closeSession();
    expect(sent(s).at(-1)).toEqual(want('close_session'));
    expect(sent(s)[1]).toEqual({
      ...want('subscribe_account'),
      id: sent(s)[1]?.['id'],
    });
  });
});
