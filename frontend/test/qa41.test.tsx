// @vitest-environment jsdom
// QA batch 41: with the web order session closed, the tester bought and
// sold a future by REST in the same run. The Positions row read rPnL net
// -0.01 (fees 0.0104) from the collateral view, but "Realized this run,
// every instrument" read 0.00 USDC: it summed the fills this page saw, and
// a fill reaches only an open order session of the page, so it saw none.
// The total now comes from the rows' own figures plus the closed
// positions' fills, and when this page missed fills it is the open
// positions' sum, said as such, or "n/a" with why: never 0.00.
import { act, cleanup, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { MarketClient } from '../src/client/market';
import { CATCH_UP_MS, OrdersClient } from '../src/client/orders';
import { Portfolio } from '../src/ui/Portfolio';
import {
  EVENTS_UNSEEN,
  FILLS_UNSEEN,
  NOT_KNOWN,
  REPORTS_UNSEEN,
  runRealized,
  runRealizedTotal,
  SealingModal,
} from '../src/ui/RunStates';
import { AccountEvents, AccountTabs, Fills, OrderHistory, Positions } from '../src/ui/Trading';
import { formatExact } from '../src/units';
import { definition, FakeNet, FakeTimers } from './fake';

afterEach(cleanup);

const E = '1806048000000000000';
const FUT = 43;

const welcome = {
  type: 'welcome',
  protocol: 1,
  feed: 1,
  heartbeatMs: 0,
  account: 7,
  runId: 'r1',
  cashDecimals: 6,
  xyzQuantum: '0.001',
};

/** The future's collateral row: realised and fees in quanta (6 decimals). */
const futRow = (lots: string, realised: string, fees: string) => ({
  positionId: String(FUT),
  instrument: FUT,
  lots,
  basis: '3010000000',
  entryPrice: '1505',
  mark: '1515',
  upnl: '20000000',
  realised,
  fees,
  funding: '0',
});

const collateral = (seq: string, rows: object[]) => ({
  seq,
  t: E,
  cash: '100000000000',
  xyz: '0',
  equity: '100000000000',
  collateral: '100000000000',
  im: '0',
  mm: '0',
  ...(rows.length === 0 ? {} : { positions: rows }),
});

/** A fill of this page's session: 1505.00 (3010 ticks of 0.5), fee 0.0052. */
const fill = (acctSeq: number, side: 'buy' | 'sell', qty: string) => ({
  type: 'fill',
  acctSeq: String(acctSeq),
  seq: String(100 + acctSeq),
  index: 0,
  t: String(BigInt(E) + BigInt(acctSeq) * 1_000_000_000n),
  session: 3,
  replayed: false,
  orderId: String(acctSeq),
  clOrdId: String(acctSeq),
  instrument: FUT,
  side,
  cumQty: qty,
  cumCash: '0',
  leaves: '0',
  status: 'filled',
  tradeId: String(500 + acctSeq),
  liquidity: 'taker',
  price: '3010',
  qty,
  fee: '5200',
});

/**
 * Both streams, the account flat, an order session opened and its replay
 * done with no fill: the run's history is loaded and holds nothing.
 */
function loaded() {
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
  ms.emit(welcome);
  ms.emit(definition(FUT, 'XYZ-F', 'Future', 2, { expiry: String(BigInt(E) * 2n) }));
  os.open();
  os.emit(welcome);
  os.emit({
    type: 'accountSnapshot',
    id: 1,
    seq: '9',
    t: E,
    orders: [],
    positions: [],
    collateral: collateral('9', []),
    liquidation: null,
  });
  expect(orders.openSession('on')).toBe(true);
  os.emit({
    type: 'sessionInfo',
    session: 3,
    account: 7,
    cod: 'on',
    cashDecimals: 6,
    xyzQuantum: '0.001',
  });
  os.emit({ type: 'replayComplete', through: '0', latest: '0' });
  expect(orders.account.historyLoaded()).toBe(true);
  return { market, orders, ms, os, timers };
}

const closedByUser = {
  type: 'sessionClosed',
  index: 0,
  t: E,
  session: 3,
  replayed: false,
  closeReason: 'logout',
  cancelled: 0,
};

/** The session closed by the user, then a future bought 2 and sold 1 by REST. */
function restRoundTrip() {
  const r = loaded();
  const { orders, os } = r;
  expect(orders.closeSession()).toBe(true);
  os.emit({
    type: 'sessionClosed',
    acctSeq: '1',
    seq: '12',
    index: 0,
    t: E,
    session: 3,
    replayed: false,
    closeReason: 'logout',
    cancelled: 0,
  });
  expect(orders.account.sessionState()).toBe('closed');
  // The account view hears the position and the collateral view; the
  // fills, reports, reach no session of this page.
  os.emit({ type: 'position', seq: '20', t: E, instrument: FUT, lots: '200' });
  os.emit({ type: 'position', seq: '21', t: E, instrument: FUT, lots: '100' });
  os.emit({ type: 'collateral', ...collateral('21', [futRow('100', '0', '10400')]) });
  return r;
}

const summary = () =>
  screen
    .getByText(/^Realized this run/)
    .closest('p')
    ?.querySelector('[class*="num"]');

const rowRpnl = () => {
  const head = [...screen.getAllByRole('columnheader')].map((h) => h.textContent);
  const at = head.indexOf('rPnL net');
  return screen
    .getAllByRole('row')
    .slice(1)
    .map((r) => r.querySelectorAll('td')[at]);
};

describe('QA 41: fills made by REST with the order session closed', () => {
  it('the ledger is empty but the run is not: the fills are marked unseen, not summed to 0', () => {
    const { market, orders } = restRoundTrip();
    expect(orders.account.ledgerCount()).toBe(0);
    expect(orders.account.fillsUnseen()).toBe(true);
    expect(runRealized(orders, market.store)).toBeNull();
    const t = runRealizedTotal(orders, market.store);
    expect(t.kind).toBe('open');
    if (t.kind === 'open') {
      expect(t.value).toEqual({ mantissa: -10400n, scale: 6 });
      expect(t.why).toBe(FILLS_UNSEEN);
    }
  });

  it('Positions: the row reads -0.01 and the total is its sum, never 0.00', () => {
    const { market, orders } = restRoundTrip();
    render(<Positions orders={orders} market={market.store} />);
    expect(rowRpnl().map((c) => c?.textContent)).toEqual(['▼ -0.01']);
    const s = summary();
    expect(s?.textContent).toBe('▼ -0.01 USDC');
    expect(s?.textContent).not.toMatch(/0\.00/);
    expect(s?.getAttribute('title')).not.toBe('0');
    expect(s?.getAttribute('title')).toMatch(/^-0\.010400: Open positions only/);
    expect(s?.getAttribute('title')).toContain(FILLS_UNSEEN);
    expect(screen.getByText(/^Realized this run/).textContent).toMatch(/open positions only/);
  });

  it('closed flat by REST too: the total is "n/a" with why, not 0.00', () => {
    const { market, orders, os } = restRoundTrip();
    render(<Positions orders={orders} market={market.store} />);
    act(() => {
      os.emit({ type: 'position', seq: '22', t: E, instrument: FUT, lots: '0' });
      os.emit({ type: 'collateral', ...collateral('22', []) });
    });
    expect(runRealizedTotal(orders, market.store)).toEqual({ kind: 'unknown', why: FILLS_UNSEEN });
    const s = summary();
    expect(s?.textContent).toBe(NOT_KNOWN);
    expect(s?.getAttribute('title')).toBe(FILLS_UNSEEN);
    expect(screen.getByText(/^Realized this run/).textContent).toMatch(/every instrument/);
  });

  it('the Portfolio card and the sealing tile use the same total', () => {
    const { market, orders, ms } = restRoundTrip();
    const { unmount } = render(
      <Portfolio market={market} orders={orders} phase="live" onClose={() => {}} />,
    );
    const card = screen.getByText('Realized · run').closest('div');
    expect(card?.textContent).toMatch(/-0\.01Derived · open positions only$/);
    expect(card?.textContent).not.toMatch(/0\.00/);
    unmount();
    act(() => {
      ms.emit({ type: 'runEnded', feedSeq: '5', releaseT: '5000' });
    });
    render(<SealingModal market={market} orders={orders} selected={null} />);
    const value = screen.getByText('rPnL, open positions only').nextSibling as HTMLElement;
    expect(value.textContent).toBe('-0.01');
  });

  it('flat after REST: the Portfolio card and the sealing tile read "n/a" with why', () => {
    const { market, orders, ms, os } = restRoundTrip();
    os.emit({ type: 'position', seq: '22', t: E, instrument: FUT, lots: '0' });
    os.emit({ type: 'collateral', ...collateral('22', []) });
    const { unmount } = render(
      <Portfolio market={market} orders={orders} phase="live" onClose={() => {}} />,
    );
    const card = screen.getByText('Realized · run').closest('div');
    expect(card?.textContent).toMatch(/^Realized · run.*n\/aDerived · fills not seen here$/);
    expect(card?.getAttribute('title')).toBe(FILLS_UNSEEN);
    unmount();
    act(() => {
      ms.emit({ type: 'runEnded', feedSeq: '5', releaseT: '5000' });
    });
    render(<SealingModal market={market} orders={orders} selected={null} />);
    const value = screen.getByText('rPnL').nextSibling as HTMLElement;
    expect(value.textContent).toBe(NOT_KNOWN);
    expect(value.querySelector('span')?.getAttribute('title')).toBe(FILLS_UNSEEN);
  });
});

describe('QA 41: fills this page saw keep the whole run total', () => {
  it('open session: the round trip is summed from its fills, -0.0104 every instrument', () => {
    const { market, orders, os } = loaded();
    os.emit(fill(2, 'buy', '100'));
    os.emit({ type: 'position', seq: '20', t: E, instrument: FUT, lots: '100' });
    os.emit(fill(3, 'sell', '100'));
    os.emit({ type: 'position', seq: '21', t: E, instrument: FUT, lots: '0' });
    expect(orders.account.fillsUnseen()).toBe(false);
    expect(runRealized(orders, market.store)).toEqual({ mantissa: -10400n, scale: 6 });
    render(<Positions orders={orders} market={market.store} />);
    expect(summary()?.textContent).toBe('▼ -0.01 USDC');
    expect(screen.getByText(/^Realized this run/).textContent).toMatch(/every instrument/);
  });

  it('an open position: the total is its row, as the row reads it', () => {
    const { market, orders, os } = loaded();
    os.emit(fill(2, 'buy', '100'));
    os.emit({ type: 'position', seq: '20', t: E, instrument: FUT, lots: '100' });
    os.emit({ type: 'collateral', ...collateral('20', [futRow('100', '0', '5200')]) });
    expect(orders.account.fillsUnseen()).toBe(false);
    render(<Positions orders={orders} market={market.store} />);
    expect(rowRpnl().map((c) => c?.textContent)).toEqual(['▼ -0.01']);
    expect(summary()?.textContent).toBe('▼ -0.01 USDC');
    expect(summary()?.getAttribute('title')).toBe('-0.005200');
  });

  it('a replay after the reopen brings the missed fills: the flag clears', () => {
    const { orders } = restRoundTrip();
    expect(orders.account.fillsUnseen()).toBe(true);
    orders.account.setReplaying(true);
    orders.account.setReplaying(false);
    expect(orders.account.fillsUnseen()).toBe(false);
  });
});

// QA N49: one position, yet for part of each second the card read another
// uPnL than the row: it waited for the next collateral view, not the mark.
describe('the uPnL totals move with the marks, as the rows do', () => {
  /** A mark, the `n`th since the instrument's book snapshot (its first message). */
  const mark = (ms: ReturnType<typeof restRoundTrip>['ms'], n: number, value: string) => {
    act(() => {
      if (n === 1) {
        ms.emit({
          type: 'bookSnapshot',
          feedSeq: '2',
          releaseT: '1000',
          instrument: FUT,
          instSeq: '1',
          part: 0,
          lastPart: true,
          levels: [],
        });
      }
      ms.emit({
        type: 'mark',
        // The release clock stands still: the mark alone moves the figure.
        feedSeq: String(2 + n),
        releaseT: '1000',
        instrument: FUT,
        instSeq: String(1 + n),
        eventT: String(n),
        value,
      });
    });
  };

  it('the Portfolio card reads what its one row reads, at each mark', () => {
    const { market, orders, ms } = restRoundTrip();
    market.watchInstrument(FUT);
    mark(ms, 1, '1510');
    const { container } = render(
      <Portfolio market={market} orders={orders} phase="live" onClose={() => {}} />,
    );
    const card = () => screen.getByText('Unrealized PnL').closest('div')?.textContent ?? '';
    let n = 1;
    const figure = (value: string) => {
      n += 1;
      mark(ms, n, value);
      return /[+-][\d,]+\.\d\d/.exec(card())?.[0] ?? '';
    };
    const a = figure('1520');
    const b = figure('1530');
    expect(a).not.toBe('');
    expect(b).not.toBe(a);
    // The positions table holds the same figure.
    expect(container.querySelector('table')?.textContent).toContain(b);
  });

  it("Trade's collapsed summary line too", () => {
    const { market, orders, ms } = restRoundTrip();
    market.watchInstrument(FUT);
    mark(ms, 1, '1510');
    render(<AccountTabs orders={orders} market={market.store} selected={FUT} collapsible />);
    const line = () => screen.getByRole('group', { name: 'account summary' }).textContent;
    const before = line();
    mark(ms, 2, '1530');
    expect(line()).not.toBe(before);
  });
});

// QA N54: a market order of 2 that traded in two fills with the session open
// all along left "open positions only", then "n/a", until a reload: both
// fills come first, then the position after each one.
describe('an order that trades in several fills', () => {
  const position = (seq: number, lots: string) => ({
    type: 'position',
    seq: String(seq),
    t: E,
    instrument: FUT,
    lots,
  });

  it('is all seen: every fill, then the position after each', () => {
    const { market, orders, os } = loaded();
    const sizes = ['100', '100', '100', '100', '100', '400'];
    sizes.forEach((q, n) => {
      os.emit({ ...fill(n + 1, 'buy', q), seq: '200' });
    });
    for (const lots of ['100', '200', '300', '400', '500', '900']) {
      os.emit(position(200, lots));
      expect(orders.account.fillsUnseen()).toBe(false);
    }
    os.emit({ ...fill(7, 'sell', '500'), seq: '210' });
    os.emit({ ...fill(8, 'sell', '400'), seq: '210' });
    os.emit(position(210, '400'));
    os.emit(position(210, '0'));
    os.emit({ type: 'collateral', ...collateral('210', []) });
    expect(orders.account.fillsUnseen()).toBe(false);
    expect(runRealizedTotal(orders, market.store).kind).toBe('run');
  });

  it("the next order's fills may come before the position of the last", () => {
    const { orders, os } = loaded();
    os.emit({ ...fill(1, 'buy', '100'), seq: '200' });
    os.emit({ ...fill(2, 'sell', '100'), seq: '201' });
    os.emit(position(200, '100'));
    os.emit(position(201, '0'));
    expect(orders.account.fillsUnseen()).toBe(false);
  });

  it('a move no fill explains is still unseen, beside fills of the same input', () => {
    const { orders, os } = loaded();
    os.emit({ ...fill(1, 'buy', '100'), seq: '200' });
    os.emit({ ...fill(2, 'buy', '100'), seq: '200' });
    os.emit(position(200, '100'));
    os.emit(position(200, '200'));
    expect(orders.account.fillsUnseen()).toBe(false);
    os.emit(position(205, '300'));
    expect(orders.account.fillsUnseen()).toBe(true);
  });

  it('a REST order that undoes the last fill is unseen too', () => {
    const { orders, os } = loaded();
    os.emit({ ...fill(1, 'buy', '100'), seq: '200' });
    os.emit(position(200, '100'));
    os.emit(position(205, '0'));
    expect(orders.account.fillsUnseen()).toBe(true);
  });
});

// QA N55: a position carried from the previous run and closed in this one
// left "n/a" for the rest of the run: its opening fill is not in this run.
describe('the server counts the closed positions', () => {
  const closed = (realised: string, fees: string) => ({ closed: { realised, fees, funding: '0' } });

  it('a carried position closed: the total, not "n/a"', () => {
    const { market, orders, os } = loaded();
    os.emit({ ...fill(1, 'sell', '100'), seq: '200' });
    os.emit({ type: 'position', seq: '200', t: E, instrument: FUT, lots: '0' });
    os.emit({ type: 'collateral', ...collateral('200', []), ...closed('37140000', '5200') });
    const total = runRealizedTotal(orders, market.store);
    expect(total.kind === 'run' && formatExact(total.value)).toBe('37.134800');
  });

  it('open rows and closed ones add up, made by REST or not', () => {
    const { market, orders, os } = restRoundTrip();
    os.emit({
      type: 'collateral',
      ...collateral('30', [futRow('100', '2000000', '10400')]),
      ...closed('-500000', '-100'),
    });
    expect(orders.account.fillsUnseen()).toBe(true);
    const total = runRealizedTotal(orders, market.store);
    expect(total.kind === 'run' && formatExact(total.value)).toBe('1.489700');
  });
});

// QA N56: after REST orders with the session closed, Fills said "No fills
// yet." beside a realized total that counted them.
describe('lists that REST orders did not reach say so', () => {
  it.each([false, true])('Fills, empty (wide: %s)', (wide) => {
    const { market, orders } = restRoundTrip();
    render(<Fills orders={orders} market={market.store} wide={wide} />);
    expect(screen.queryByText(/No fills yet/)).toBeNull();
    expect(screen.getByText(`${FILLS_UNSEEN}.`)).toBeTruthy();
  });

  it.each([false, true])('Fills, with others of this page (wide: %s)', (wide) => {
    const { market, orders, os } = loaded();
    os.emit({ ...fill(1, 'buy', '100'), seq: '200' });
    os.emit({ type: 'position', seq: '200', t: E, instrument: FUT, lots: '100' });
    render(<Fills orders={orders} market={market.store} wide={wide} />);
    expect(screen.queryByText(`${FILLS_UNSEEN}.`)).toBeNull();
    act(() => {
      orders.closeSession();
      os.emit({ ...closedByUser, acctSeq: '2', seq: '201' });
      os.emit({ type: 'position', seq: '205', t: E, instrument: FUT, lots: '0' });
    });
    expect(screen.getByText(`${FILLS_UNSEEN}.`)).toBeTruthy();
    expect(screen.getByRole('table')).toBeTruthy();
  });

  it('Order history', () => {
    const { market, orders } = restRoundTrip();
    render(<OrderHistory orders={orders} market={market.store} />);
    expect(screen.queryByText(/No ended orders yet/)).toBeNull();
    expect(screen.getByText(`${REPORTS_UNSEEN}.`)).toBeTruthy();
  });
});

// QA N57: with the session open, a REST order left the lists asking to open
// it. The page now asks for what it missed.
describe('a REST order beside an open session', () => {
  const position = (seq: number, lots: string) => ({
    type: 'position',
    seq: String(seq),
    t: E,
    instrument: FUT,
    lots,
  });
  const asked = (os: { sent: unknown[] }) =>
    os.sent
      .map((m) => m as { type: string; from?: string })
      .filter((m) => m.type === 'reportReplayRequest')
      .map((m) => m.from);

  it('its fills are loaded by themselves, and the lists never ask for it', () => {
    const { market, orders, os, timers } = loaded();
    os.emit({ ...fill(1, 'buy', '900'), seq: '200' });
    os.emit(position(200, '900'));
    render(<Fills orders={orders} market={market.store} wide />);
    act(() => {
      os.emit(position(205, '800'));
      os.emit(position(206, '700'));
    });
    expect(orders.account.fillsUnseen()).toBe(true);
    expect(screen.queryByText(`${FILLS_UNSEEN}.`)).toBeNull();
    expect(asked(os)).toEqual(['1']);
    timers.advance(CATCH_UP_MS);
    expect(asked(os)).toEqual(['1', '2']);
    // The lists keep their figures while it runs.
    expect(orders.account.isReplaying()).toBe(false);
    act(() => {
      os.emit({ ...fill(2, 'sell', '100'), seq: '205', replayed: true });
      os.emit({ ...fill(3, 'sell', '100'), seq: '206', replayed: true });
      os.emit({ type: 'replayComplete', through: '3', latest: '3' });
    });
    expect(orders.account.fillsUnseen()).toBe(false);
    expect(screen.getAllByRole('row')).toHaveLength(4);
    timers.advance(CATCH_UP_MS * 5);
    expect(asked(os)).toHaveLength(2);
  });

  it('a fill the replay brought before its position is not taken for a missing one', () => {
    const { orders, os, timers } = loaded();
    os.emit(position(200, '100'));
    timers.advance(CATCH_UP_MS);
    os.emit({ ...fill(1, 'buy', '100'), seq: '200', replayed: true });
    os.emit({ ...fill(2, 'buy', '100'), seq: '201', replayed: true });
    os.emit({ type: 'replayComplete', through: '2', latest: '2' });
    os.emit(position(201, '200'));
    expect(orders.account.fillsUnseen()).toBe(false);
  });

  it('a report with no message is not asked for again', () => {
    const { os, timers } = loaded();
    os.emit(position(200, '100'));
    timers.advance(CATCH_UP_MS);
    // acctSeq 1 is a carried position: no message has it.
    os.emit({ ...fill(2, 'buy', '100'), seq: '200', replayed: true });
    os.emit({ type: 'replayComplete', through: '2', latest: '2' });
    os.emit(position(210, '300'));
    timers.advance(CATCH_UP_MS);
    expect(asked(os)).toEqual(['1', '1', '3']);
  });

  it('a refused catch-up is not repeated, and the lists say how to load the rest', () => {
    const { orders, os, timers } = loaded();
    os.emit(position(200, '100'));
    timers.advance(CATCH_UP_MS);
    const last = os.sent[os.sent.length - 1] as { reqId: string };
    os.emit({
      type: 'edgeReject',
      refTemplate: 'reportReplayRequest',
      reqRef: last.reqId,
      clOrdId: '0',
      orderId: '0',
      reason: 'NotExternal',
      text: '',
    });
    expect(orders.account.missesReports()).toBe(true);
    os.emit(position(210, '300'));
    timers.advance(CATCH_UP_MS * 5);
    expect(asked(os)).toHaveLength(2);
  });

  it('an order cancelled by REST with no fill reaches the history (QA N59)', () => {
    const { market, orders, os, timers } = loaded();
    render(<OrderHistory orders={orders} market={market.store} />);
    const row = {
      t: E,
      orderId: '77',
      clOrdId: '1',
      session: 9,
      instrument: FUT,
      side: 'buy',
      cumQty: '0',
      cumCash: '0',
    };
    act(() => {
      os.emit({ type: 'openOrder', seq: '200', ...row, price: '10', leaves: '5', status: 'new' });
      os.emit({
        type: 'openOrder',
        seq: '201',
        ...row,
        price: '10',
        leaves: '0',
        status: 'cancelled',
      });
    });
    expect(orders.account.fillsUnseen()).toBe(false);
    timers.advance(CATCH_UP_MS);
    expect(asked(os)).toEqual(['1', '1']);
    act(() => {
      os.emit({
        type: 'orderDone',
        acctSeq: '2',
        seq: '201',
        index: 0,
        replayed: true,
        ...row,
        leaves: '0',
        status: 'cancelled',
        terminal: 'cancelled',
        cancelReason: 'requested',
      });
      os.emit({ type: 'replayComplete', through: '2', latest: '2' });
    });
    expect(screen.getAllByRole('row')).toHaveLength(2);
    timers.advance(CATCH_UP_MS * 5);
    expect(asked(os)).toHaveLength(2);
  });

  it('an order of this session ends with its report: nothing is asked for', () => {
    const { orders, os, timers } = loaded();
    const row = {
      t: E,
      orderId: '78',
      clOrdId: '1',
      session: 3,
      instrument: FUT,
      side: 'buy',
      cumQty: '0',
      cumCash: '0',
      leaves: '0',
      status: 'cancelled',
    };
    const done = {
      type: 'orderDone',
      acctSeq: '1',
      seq: '200',
      index: 0,
      replayed: false,
      ...row,
      terminal: 'cancelled',
      cancelReason: 'requested',
    };
    os.emit({ type: 'openOrder', seq: '200', ...row, price: '10' });
    os.emit(done);
    os.emit({ ...done, acctSeq: '2', seq: '201', orderId: '79' });
    os.emit({ type: 'openOrder', seq: '201', ...row, orderId: '79', price: '10' });
    expect(orders.account.endsUnseen()).toBe(false);
    timers.advance(CATCH_UP_MS * 5);
    expect(asked(os)).toEqual(['1']);
  });
});

describe('the realized card counts every fill (QA N58)', () => {
  it('past the fills the list keeps', () => {
    const { market, orders, os } = loaded();
    for (let n = 1; n <= 63; n++) os.emit({ ...fill(n, 'buy', '1'), seq: '200' });
    os.emit({ type: 'position', seq: '200', t: E, instrument: FUT, lots: '63' });
    os.emit({
      type: 'collateral',
      ...collateral('200', [futRow('63', '0', '0')]),
      closed: { realised: '0', fees: '0', funding: '0' },
    });
    render(<Portfolio market={market} orders={orders} phase="live" onClose={() => {}} />);
    const card = screen.getByText('Realized · run').closest('div');
    expect(card?.textContent).toContain('from 63 fills');
  });
});

// QA N60: closing the session cancels its own orders, and the notice blamed
// REST or another tab; a trigger cancelled by REST promised a row that the
// account events never listed.
describe('the notices of missed reports', () => {
  it('blame nobody', () => {
    for (const text of [FILLS_UNSEEN, REPORTS_UNSEEN, EVENTS_UNSEEN]) {
      expect(text).not.toMatch(/REST|another tab/);
    }
  });

  it('a trigger cancelled with the session closed is of the events, and is listed once loaded', () => {
    const { market, orders, os } = loaded();
    const row = {
      triggerId: '4',
      clOrdId: '9',
      session: 9,
      instrument: FUT,
      side: 'sell',
      qty: '1',
      source: 'mark',
      op: 'atOrBelow',
      level: '1500',
      ordType: 'market',
      price: '0',
      tif: 'ioc',
      reduceOnly: true,
      oco: '0',
    };
    os.emit({ type: 'openTrigger', seq: '200', t: E, ...row, status: 'open' });
    act(() => {
      orders.closeSession();
      os.emit({ ...closedByUser, acctSeq: '2', seq: '201' });
      os.emit({ type: 'openTrigger', seq: '205', t: E, ...row, status: 'cancelled' });
    });
    expect(orders.account.missesEnds(true)).toBe(true);
    expect(orders.account.missesEnds(false)).toBe(false);
    render(<AccountEvents orders={orders} market={market.store} />);
    expect(screen.getByText(`${EVENTS_UNSEEN}.`)).toBeTruthy();
    act(() => {
      os.emit({
        type: 'triggerCancelled',
        acctSeq: '3',
        seq: '205',
        index: 0,
        t: E,
        session: 9,
        replayed: true,
        reqRef: '0',
        reqSession: 0,
        triggerId: '4',
        reason: 'requested',
      });
    });
    expect(screen.queryByText(`${EVENTS_UNSEEN}.`)).toBeNull();
    expect(screen.getByText('Trigger cancelled')).toBeTruthy();
  });
});
