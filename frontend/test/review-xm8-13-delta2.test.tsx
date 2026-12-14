// @vitest-environment jsdom
// XM8-13 second delta review: its probes, as tests. A pair's stray leg is
// held until the venue reports it gone (or fired); Positions keeps the
// focus on its rows and says "closed" only when a position went flat.
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import type { Instrument, MarketStore } from '../src/store/market';
import { publishedFromWire } from '../src/units';
import { LostTriggers } from '../src/ui/OpenTriggers';
import { Positions } from '../src/ui/Trading';
import { definition, FakeNet, FakeTimers } from './fake';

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
const marketAt = (mark: string) =>
  ({
    instrument: () => instrument,
    subscribe: () => () => undefined,
    version: () => 0,
    connectionState: () => 'open',
    trades: () => [],
    mark: () => publishedFromWire(mark),
    indexValue: () => null,
  }) as unknown as MarketStore;

const info = (session: number) => ({
  type: 'sessionInfo',
  session,
  account: 7,
  cod: 'off',
  cashDecimals: 6,
  xyzQuantum: '0.001',
});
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
    heartbeatMs: 0,
    account: 7,
    runId: 'r',
    cashDecimals: 6,
    xyzQuantum: '0.001',
  });
  orders.openSession('off');
  s.emit(info(3));
  return { orders, s };
}
const sent = (s: { sent: unknown[] }, type: string) =>
  (s.sent as { type: string }[]).filter((m) => m.type === type) as Record<string, unknown>[];
const row = {
  triggerId: '4',
  clOrdId: '77',
  session: 3,
  instrument: 42,
  side: 'sell',
  qty: '10',
  source: 'mark',
  op: 'atOrBelow',
  level: '2800',
  ordType: 'market',
  price: '0',
  tif: '',
  reduceOnly: true,
  oco: '0',
};
const base = (acctSeq: number, owner: number, replayed = false) => ({
  acctSeq: String(acctSeq),
  seq: String(100 + acctSeq),
  index: 0,
  t: '2',
  session: owner,
  replayed,
  reqRef: '0',
  reqSession: owner,
});
const snapshot = (seq: number, triggers: unknown[]) => ({
  type: 'accountSnapshot',
  id: 9,
  seq: String(seq),
  t: '1',
  orders: [],
  triggers,
  positions: [],
  collateral: null,
  liquidation: null,
});
const leg = (id: string, cl: string, op: string, level: string) => ({
  ...row,
  triggerId: id,
  clOrdId: cl,
  op,
  level,
  oco: '1',
});
const rePlace = () => screen.getByRole('button', { name: 'Re-place' });
const lostLine = (o: OrdersClient) =>
  o.account
    .lostTriggers()
    .map(
      (l) =>
        `${l.triggerId}:lvl${l.row.level}:oco${l.row.oco}:s${l.session}${l.sending ? ':sending' : ''}${l.unsettled ? ':unsettled' : ''}${l.failed === null ? '' : `:"${l.failed}"`}`,
    )
    .join(' | ');

/** A lost pair (4 TP 3200, 5 SL 2800) re-placed on session 5; SL accepted as 41, TP refused. */
function halfAccepted() {
  const { orders, s } = session();
  render(<LostTriggers orders={orders} market={marketAt('1500')} />);
  act(() => {
    s.emit(snapshot(10, [leg('4', '1', 'atOrAbove', '3200'), leg('5', '2', 'atOrBelow', '2800')]));
    s.emit({ type: 'triggerCancelled', ...base(1, 3), triggerId: '4', reason: 'sessionClosed' });
    s.emit({ type: 'triggerCancelled', ...base(2, 3), triggerId: '5', reason: 'sessionClosed' });
    s.emit(info(5));
    s.emit({ type: 'replayComplete', through: '2', latest: '2' });
  });
  fireEvent.click(rePlace());
  const a = sent(s, 'placeTrigger');
  act(() => {
    s.emit({
      type: 'triggerAccepted',
      ...base(3, 5),
      ...row,
      session: 5,
      triggerId: '41',
      clOrdId: a[1]?.['clOrdId'],
      oco: a[1]?.['oco'],
      op: 'atOrBelow',
      level: '2800',
      reqRef: a[1]?.['reqId'],
    });
    s.emit({
      type: 'triggerRejected',
      ...base(4, 5),
      clOrdId: a[0]?.['clOrdId'],
      reason: 'session',
      reqRef: a[0]?.['reqId'],
    });
  });
  return { orders, s, a };
}

const disabled = () => (rePlace() as HTMLButtonElement).disabled;

describe('a pair whose stray leg is being cancelled', () => {
  it('NP1: held until the venue reports it gone; after a drop, the pair goes once', () => {
    const { orders, s, a } = halfAccepted();
    expect(sent(s, 'cancelTrigger')).toHaveLength(1);
    expect(disabled()).toBe(true);
    expect(lostLine(orders)).toContain('Held: cancelling it at the venue');
    act(() => {
      orders.account.closed();
      s.emit(info(6));
      s.emit({
        type: 'triggerCancelled',
        ...base(5, 5, true),
        triggerId: '41',
        reason: 'sessionClosed',
      });
      s.emit({ type: 'replayComplete', through: '5', latest: '5' });
    });
    expect(orders.account.lostTriggers().map((l) => l.triggerId)).toEqual([4n, 5n]);
    expect(lostLine(orders)).toContain('Not placed: its paired leg was refused');
    fireEvent.click(rePlace());
    const b = sent(s, 'placeTrigger').slice(a.length);
    expect(b).toHaveLength(2);
    expect(b[0]?.['oco']).not.toBe('0');
    expect(b[1]?.['oco']).toBe(b[0]?.['oco']);
  });

  it('NP2: the stray leg fires first: it leaves, and its pair is not placed again', () => {
    const { orders, s, a } = halfAccepted();
    act(() => {
      s.emit({
        type: 'triggerFired',
        ...base(5, 5),
        triggerId: '41',
        clOrdId: a[1]?.['clOrdId'],
        qty: '1',
      });
    });
    expect(orders.account.lostTriggers().map((l) => l.triggerId)).toEqual([4n]);
    expect(lostLine(orders)).toContain('Not placed again: its paired leg fired');
    expect(disabled()).toBe(true);
  });

  it('NP3: a gateway error on the other leg sends the cancel at once', () => {
    const { orders, s } = session();
    render(<LostTriggers orders={orders} market={marketAt('1500')} />);
    act(() => {
      s.emit(
        snapshot(10, [leg('4', '1', 'atOrAbove', '3200'), leg('5', '2', 'atOrBelow', '2800')]),
      );
      s.emit({ type: 'triggerCancelled', ...base(1, 3), triggerId: '4', reason: 'sessionClosed' });
      s.emit({ type: 'triggerCancelled', ...base(2, 3), triggerId: '5', reason: 'sessionClosed' });
      s.emit(info(5));
    });
    fireEvent.click(rePlace());
    const a = sent(s, 'placeTrigger');
    act(() => {
      s.emit({
        type: 'triggerAccepted',
        ...base(3, 5),
        ...row,
        session: 5,
        triggerId: '41',
        clOrdId: a[1]?.['clOrdId'],
        oco: a[1]?.['oco'],
        op: 'atOrBelow',
        level: '2800',
        reqRef: a[1]?.['reqId'],
      });
      s.emit({
        type: 'error',
        id: JSON.parse(String(a[0]?.['reqId'])) as number,
        reason: 'RateLimited',
      });
    });
    expect(sent(s, 'cancelTrigger').map((m) => m['clOrdId'])).toEqual([a[1]?.['clOrdId']]);
    expect(disabled()).toBe(true);
  });

  it('NP4: a recovery that stops short keeps it held; a full one releases it', () => {
    const { orders, s } = session();
    render(<LostTriggers orders={orders} market={marketAt('1500')} />);
    act(() => {
      s.emit(snapshot(10, [row]));
      s.emit({ type: 'triggerCancelled', ...base(1, 3), triggerId: '4', reason: 'sessionClosed' });
      s.emit(info(5));
    });
    fireEvent.click(rePlace());
    act(() => {
      orders.account.closed();
      s.emit(info(6));
      s.emit({ type: 'replayComplete', through: '1', latest: '50' });
      s.emit({ type: 'replayComplete', through: '1', latest: '50' });
    });
    expect(disabled()).toBe(true);
    act(() => {
      orders.account.closed();
      s.emit(info(7));
      s.emit({ type: 'replayComplete', through: '50', latest: '50' });
    });
    expect(orders.account.lostTriggers().map((l) => l.unsettled)).toEqual([false]);
  });
});
// ----- Positions -----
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
  ms.emit({
    type: 'welcome',
    protocol: 1,
    feed: 1,
    heartbeatMs: 0,
    account: 7,
    runId: 'r',
    cashDecimals: 6,
    xyzQuantum: '0.001',
  });
  ms.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
  ms.emit(definition(43, 'ABC-PERP', 'Perpetual', 2));
  ms.emit(definition(44, 'DEF-PERP', 'Perpetual', 3));
  os.open();
  os.emit({
    type: 'welcome',
    protocol: 1,
    feed: 1,
    heartbeatMs: 0,
    account: 7,
    runId: 'r',
    cashDecimals: 6,
    xyzQuantum: '0.001',
  });
  orders.openSession('on');
  os.emit(info(3));
  os.emit({
    type: 'accountSnapshot',
    id: 1,
    seq: '1',
    t: '1',
    orders: [],
    triggers: [],
    positions: [
      { instrument: 42, lots: '300' },
      { instrument: 43, lots: '200' },
      { instrument: 44, lots: '100' },
    ],
    collateral: null,
    liquidation: null,
  });
  return { market, orders, ms, os };
}
const where = () => {
  const a = document.activeElement;
  if (a === null || a === document.body) return 'BODY';
  return `${a.tagName}[${a.getAttribute('aria-label') ?? ''}]`;
};
const liveText = () =>
  document.querySelector('section[aria-label="positions"] p[aria-live="polite"]')?.textContent ??
  '(none)';
const openTpSl = (sym: string) => {
  fireEvent.click(screen.getByRole('button', { name: `TP/SL ${sym} position` }));
  screen.getByLabelText('take profit price').focus();
};
const flat = (os: { emit: (m: object) => void }, id: number, seq: number) => {
  act(() => {
    os.emit({ type: 'position', seq: String(seq), t: '1', instrument: id, lots: '0' });
  });
};

const tpSlButton = (sym: string) => screen.getByRole('button', { name: `TP/SL ${sym} position` });

describe('Positions keeps the focus when a row goes', () => {
  it('BP1: the middle row closes with its dialog focused: the next row, and it is said', () => {
    const c = trading();
    render(<Positions orders={c.orders} market={c.market.store} />);
    openTpSl('ABC-PERP');
    flat(c.os, 43, 5);
    expect(document.activeElement).toBe(tpSlButton('DEF-PERP'));
    expect(liveText()).toBe('ABC-PERP position closed; TP/SL not placed');
  });
  it('BP2: the TP/SL button holds the focus (dialog closed) when the position closes', () => {
    const c = trading();
    render(<Positions orders={c.orders} market={c.market.store} />);
    openTpSl('XYZ-PERP');
    fireEvent.keyDown(screen.getByLabelText('take profit price'), { key: 'Escape' });
    expect(document.activeElement).toBe(tpSlButton('XYZ-PERP'));
    flat(c.os, 42, 5);
    expect(where()).not.toBe('BODY');
    expect(document.activeElement).toBe(tpSlButton('ABC-PERP'));
    expect(liveText()).toBe('XYZ-PERP position closed');
  });
  it('BP3: the same text twice is announced twice (a new node)', () => {
    const c = trading();
    render(<Positions orders={c.orders} market={c.market.store} />);
    const region = document.querySelector('section[aria-label="positions"] p[aria-live="polite"]');
    let mutations = 0;
    const mo = new MutationObserver((l) => {
      mutations += l.length;
    });
    if (region !== null)
      mo.observe(region, { childList: true, characterData: true, subtree: true });
    openTpSl('XYZ-PERP');
    flat(c.os, 42, 5);
    mutations += mo.takeRecords().length;
    const first = mutations;
    act(() => {
      c.os.emit({ type: 'position', seq: '6', t: '1', instrument: 42, lots: '300' });
    });
    openTpSl('XYZ-PERP');
    flat(c.os, 42, 7);
    mutations += mo.takeRecords().length;
    mo.disconnect();
    expect(first).toBeGreaterThan(0);
    expect(mutations).toBeGreaterThan(first);
  });
  it('BP4: a filter change moves the focus but says nothing', () => {
    const c = trading();
    const { rerender } = render(<Positions orders={c.orders} market={c.market.store} only={42} />);
    openTpSl('XYZ-PERP');
    rerender(<Positions orders={c.orders} market={c.market.store} only={43} />);
    expect(where()).not.toBe('BODY');
    expect(liveText()).toBe('');
  });
  it('BP6: a new run says nothing', () => {
    const c = trading();
    render(<Positions orders={c.orders} market={c.market.store} />);
    openTpSl('XYZ-PERP');
    act(() => {
      c.orders.account.reset();
    });
    expect(liveText()).toBe('');
  });
  it('BP7: the last position closes: the panel', () => {
    const c = trading();
    render(<Positions orders={c.orders} market={c.market.store} />);
    flat(c.os, 43, 5);
    flat(c.os, 44, 6);
    openTpSl('XYZ-PERP');
    flat(c.os, 42, 7);
    expect(document.activeElement?.getAttribute('aria-label')).toBe('positions');
    expect(liveText()).toBe('XYZ-PERP position closed; TP/SL not placed');
  });
});
