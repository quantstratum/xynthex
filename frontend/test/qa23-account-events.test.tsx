// @vitest-environment jsdom
// QA 23: the Trade screen's Account events tab and Portfolio's Account
// events panel are one list (79), fills included, also after a reload, with
// "This instrument" filtering by the event's instrument; a fill names its
// instrument (82).
import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import type { FillEvent } from '../src/store/account';
import type { Instrument, MarketStore } from '../src/store/market';
import type { Lots, Ticks } from '../src/units';
import { publishedFromWire } from '../src/units';
import { fillText, fillTitle } from '../src/ui/AccountTimeline';
import { accountTimeline, Portfolio } from '../src/ui/Portfolio';
import { AccountTabs } from '../src/ui/Trading';
import { definition, FakeNet, FakeTimers, released, type FakeSocket } from './fake';

afterEach(cleanup);

const E = '1806048000000000000';
const welcome = {
  type: 'welcome',
  protocol: 1,
  feed: 1,
  heartbeatMs: 0,
  account: 7,
  runId: 'r',
  cashDecimals: 6,
  xyzQuantum: '0.001',
};
const sessionInfo = (session: number) => ({
  type: 'sessionInfo',
  session,
  account: 7,
  cod: 'on',
  cashDecimals: 6,
  xyzQuantum: '0.001',
});
const PERP = 1;
const FUT = 2;

/** A market and an orders stream with a perp and a dated future listed, the session open. */
function connect(session: number) {
  const net = new FakeNet();
  const timers = new FakeTimers();
  const options = { url: 'u', token: 't', socket: net.factory, timers };
  const market = new MarketClient(options);
  const orders = new OrdersClient(options);
  market.start();
  const ms = net.last();
  ms.open();
  ms.emit(welcome);
  market.watch('all');
  const sub = (ms.sent as { type: string; id: number }[]).find((m) => m.type === 'subscribe');
  ms.emit({ type: 'definitionsEnd', id: sub?.id ?? 0, defSeq: '0' });
  ms.emit(definition(PERP, 'XYZ-PERP', 'Perpetual', 1));
  ms.emit(
    definition(FUT, 'XYZ-20270108', 'Future', 2, {
      tick: '0.01',
      lot: '1',
      expiry: '1830902400000000000',
    }),
  );
  ms.emit({
    type: 'mark',
    ...released(2),
    instrument: PERP,
    instSeq: '1',
    eventT: '2',
    value: '1000',
  });
  orders.start();
  const os = net.last();
  os.open();
  os.emit(welcome);
  act(() => {
    orders.openSession('on');
    os.emit(sessionInfo(session));
  });
  return { market, orders, ms, os };
}

const fill = (
  acctSeq: number,
  orderId: number,
  instrument: number,
  side: 'buy' | 'sell',
  price: string,
  qty: string,
  replayed = false,
) => ({
  type: 'fill',
  acctSeq: String(acctSeq),
  seq: String(100 + acctSeq),
  index: 0,
  t: String(BigInt(E) + BigInt(acctSeq) * 1_000_000_000n),
  session: 3,
  replayed,
  orderId: String(orderId),
  clOrdId: String(acctSeq),
  instrument,
  side,
  cumQty: qty,
  cumCash: '0',
  leaves: '0',
  status: 'filled',
  tradeId: String(500 + acctSeq),
  liquidity: 'taker',
  price,
  qty,
  fee: null,
});

/** Four fills on two instruments, as in the QA session. */
function fourFills(os: FakeSocket, replayed = false) {
  os.emit(fill(1, 77401, FUT, 'buy', '100342', '100', replayed));
  os.emit(fill(2, 77405, PERP, 'buy', '2000', '100', replayed));
  os.emit(fill(3, 77409, FUT, 'sell', '100350', '100', replayed));
  os.emit(fill(4, 77412, PERP, 'buy', '2001', '1', replayed));
}

const rows = (region: HTMLElement) =>
  [...region.querySelectorAll('li')].map((li) => li.children[1]?.textContent ?? '');

/** The Trade screen's bottom panel on its Account events tab. */
function tradeEvents() {
  // The lists with no control inside are a Tab stop each (QA N148).
  for (const [label, name] of [
    [/^Fills/, 'account: fills'],
    [/^Order history/, 'account: history'],
  ] as const) {
    const other = screen.getAllByRole('tab').find((t) => label.test(t.textContent));
    if (other === undefined) throw new Error(`no ${name} tab`);
    fireEvent.click(other);
    const box = screen.getByRole('tabpanel', { name });
    expect(box.tabIndex).toBe(0);
    // A list opens at its top, not where the last one was left (QA N149).
    expect(box.scrollTop).toBe(0);
    box.scrollTop = 200;
  }
  const tab = screen.getAllByRole('tab').find((t) => /^Account events/.test(t.textContent));
  if (tab === undefined) throw new Error('no Account events tab');
  fireEvent.click(tab);
  const panel = screen.getByRole('tabpanel', { name: 'account: events' });
  expect(panel.tabIndex).toBe(0);
  expect(panel.scrollTop).toBe(0);
  return within(panel).getByRole('region', { name: 'account events' });
}

const portfolioEvents = () =>
  within(screen.getByRole('region', { name: 'account health and events' })).getByRole('region', {
    name: 'account events',
  });

describe('79: one account events list in Trade and in Portfolio', () => {
  it('both list the four fills and the session, the same rows', () => {
    const c = connect(1);
    act(() => {
      fourFills(c.os);
      c.os.emit({ type: 'replayComplete', through: '4', latest: '4' });
    });
    render(
      <>
        <AccountTabs orders={c.orders} market={c.market.store} selected={PERP} />
        <Portfolio market={c.market} orders={c.orders} phase="live" onClose={() => {}} />
      </>,
    );
    const trade = rows(tradeEvents());
    expect(trade.filter((r) => r.startsWith('Fill'))).toHaveLength(4);
    expect(trade.some((r) => r.startsWith('Sessionsession 1 · acct 7'))).toBe(true);
    expect(rows(portfolioEvents())).toEqual(trade);
  });

  it('after a reload the replayed history is in the tab (no fills before the session reopens)', () => {
    // A reload: a new client, the history comes back in the replay the
    // reopened session asks for, from the first report.
    const c = connect(4);
    const replay = (c.os.sent as { type: string; from?: string }[]).find(
      (m) => m.type === 'reportReplayRequest',
    );
    expect(replay?.from).toBe('1');
    render(<AccountTabs orders={c.orders} market={c.market.store} selected={PERP} />);
    const region = tradeEvents();
    expect(region.textContent).toContain('History not loaded');
    act(() => {
      fourFills(c.os, true);
      c.os.emit({ type: 'replayComplete', through: '4', latest: '4' });
    });
    const list = rows(region);
    expect(list.filter((r) => r.startsWith('Fill'))).toHaveLength(4);
    expect(list.some((r) => r.startsWith('Sessionsession 4'))).toBe(true);
    expect(region.textContent).not.toContain('History not loaded');
  });

  it('says so when the server no longer keeps the start of the history', () => {
    const c = connect(4);
    render(<AccountTabs orders={c.orders} market={c.market.store} selected={PERP} />);
    const region = tradeEvents();
    act(() => {
      c.os.emit({ type: 'replayGap', oldest: '3' });
      c.os.emit(fill(3, 77409, FUT, 'sell', '100350', '100', true));
      c.os.emit(fill(4, 77412, PERP, 'buy', '2001', '1', true));
      c.os.emit({ type: 'replayComplete', through: '4', latest: '4' });
    });
    expect(rows(region).filter((r) => r.startsWith('Fill'))).toHaveLength(2);
    expect(region.textContent).toContain(
      'Reports before 3 are no longer kept by the server: earlier events are not listed.',
    );
  });

  it('"This instrument" keeps that instrument\'s events and the account\'s own', () => {
    const c = connect(1);
    act(() => {
      fourFills(c.os);
      c.os.emit({ type: 'replayComplete', through: '4', latest: '4' });
    });
    render(<AccountTabs orders={c.orders} market={c.market.store} selected={FUT} />);
    const region = tradeEvents();
    expect(rows(region).filter((r) => r.startsWith('Fill'))).toHaveLength(4);
    fireEvent.click(screen.getByRole('checkbox', { name: 'This instrument' }));
    const list = rows(region);
    const fills = list.filter((r) => r.startsWith('Fill'));
    expect(fills).toHaveLength(2);
    for (const f of fills) expect(f).toContain(' XYZ-20270108 @ ');
    // The session names no instrument: it stays, and the panel says why.
    expect(list.some((r) => r.startsWith('Session'))).toBe(true);
    expect(region.textContent).toContain(
      "XYZ-20270108 events, with the account's own (session, liquidation)",
    );
    // The same filter in the list builder, by instrument id.
    const only = accountTimeline(c.orders, c.market.store, 50, { only: PERP });
    expect(only.map((e) => e.instrument)).toEqual([PERP, PERP, null]);
  });
});

describe('82: a fill names its instrument', () => {
  const future = {
    id: FUT,
    symbol: 'XYZ-20270108',
    tick: publishedFromWire('0.01'),
    lot: publishedFromWire('1'),
  } as unknown as Instrument;
  const market = {
    instrument: (id: number) => (id === FUT ? future : undefined),
  } as unknown as MarketStore;
  const bare: FillEvent = {
    acctSeq: 1n,
    t: 1n,
    orderId: 77409n,
    instrument: FUT,
    side: 'buy',
    price: 100342n as Ticks,
    qty: 100n as Lots,
    replayed: false,
    liquidity: 'taker',
  };
  const f: FillEvent = { ...bare, tradeId: 9n };
  it('side, quantity, symbol, price and liquidity; the order and trade in its title', () => {
    expect(fillText(market, f)).toBe('BUY 100 XYZ-20270108 @ 1,003.42 taker');
    expect(fillTitle(f)).toBe('Order 77409, trade 9');
    expect(fillTitle(bare)).toBe('Order 77409');
  });
  it('an instrument not (yet) listed is named by its id', () => {
    expect(fillText(market, { ...f, instrument: 9, side: 'sell' })).toBe(
      'SELL 100 instrument 9 @ 100342 taker',
    );
  });
  it('the same line in Trade and in Portfolio, with the order and trade in its title', () => {
    const c = connect(1);
    act(() => {
      c.os.emit(fill(3, 77409, FUT, 'sell', '923', '1'));
      c.os.emit({ type: 'replayComplete', through: '3', latest: '3' });
    });
    render(
      <>
        <AccountTabs orders={c.orders} market={c.market.store} selected={PERP} />
        <Portfolio market={c.market} orders={c.orders} phase="live" onClose={() => {}} />
      </>,
    );
    for (const region of [tradeEvents(), portfolioEvents()]) {
      const line = within(region).getByText('SELL 1 XYZ-20270108 @ 9.23 taker');
      expect(line.getAttribute('title')).toBe('Order 77409, trade 503');
    }
  });
});
