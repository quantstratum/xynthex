// @vitest-environment jsdom
// QA batch 37: the Positions Close (N8, N9) and the Positions figures (N10, N11).
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import type { Instrument, MarketStore } from '../src/store/market';
import { publishedFromWire } from '../src/units';
import { Positions, RPNL_NET_TITLE, TicketPanel, totalUnrealized } from '../src/ui/Trading';
import { decodeOrder } from '../src/wire/orders';
import { definition, FakeNet, FakeTimers, SEND } from './fake';

afterEach(cleanup);

const E = '1806048000000000000';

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

const welcome = (runId: string) => ({
  type: 'welcome',
  protocol: 1,
  feed: 1,
  heartbeatMs: 0,
  account: 7,
  runId,
  cashDecimals: 6,
  xyzQuantum: '0.001',
});

/** TIF and Reduce only are under the ticket's More (QA 57): open them. */
function moreOptions() {
  const more = screen.queryByRole('button', { name: /^More options/ });
  if (more !== null) fireEvent.click(more);
}

/** A market and an orders client with an open order session. */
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
  ms.emit(welcome('r'));
  ms.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
  os.open();
  os.emit(welcome('r'));
  orders.openSession('on');
  os.emit({
    type: 'sessionInfo',
    session: 3,
    account: 7,
    cod: 'on',
    cashDecimals: 6,
    xyzQuantum: '0.001',
  });
  return { orders, os };
}

const closePrefill = { n: 1, side: 'buy' as const, qty: 300n as never, close: true };

describe('N8, N9: Close prepares a reduce only market order whatever the ticket held', () => {
  it('from the Stop tab: Market, the full size, no trigger, reduce only', () => {
    const { orders, os } = trading();
    const { rerender } = render(<TicketPanel orders={orders} instrument={instrument} />);
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }));
    fireEvent.change(screen.getByLabelText('trigger price'), { target: { value: '1200' } });
    fireEvent.change(screen.getByLabelText('trigger quantity'), { target: { value: '3' } });
    rerender(<TicketPanel orders={orders} instrument={instrument} prefill={closePrefill} />);
    expect(screen.getByRole('button', { name: 'Stop' }).getAttribute('aria-pressed')).toBe('false');
    expect(screen.getByRole('button', { name: 'Market' }).getAttribute('aria-pressed')).toBe(
      'true',
    );
    moreOptions();
    expect(screen.getByRole<HTMLInputElement>('checkbox', { name: 'Reduce only' }).checked).toBe(
      true,
    );
    const send = screen.getByRole<HTMLButtonElement>('button', { name: SEND });
    expect(send.textContent).toMatch(/^Buy 3\.00 XYZ-PERP at market/);
    fireEvent.click(send);
    expect(os.sent.at(-1)).toMatchObject({
      type: 'newOrder',
      side: 'buy',
      ordType: 'market',
      tif: 'ioc',
      qty: '300',
      reduceOnly: true,
    });
    // No trigger went out. After Send the Stop tab is back as the user
    // left it, level and size included (QA 38 N13: it was started over).
    expect((os.sent as { type: string }[]).some((m) => m.type === 'newTrigger')).toBe(false);
    expect(screen.getByRole('button', { name: 'Stop' }).getAttribute('aria-pressed')).toBe('true');
    expect(screen.getByLabelText<HTMLInputElement>('trigger price').value).toBe('1200');
    expect(screen.getByLabelText<HTMLInputElement>('trigger quantity').value).toBe('3');
  });

  it('from Limit: reduce only is checked, and the user own setting is back after Send', () => {
    const { orders, os } = trading();
    const { rerender } = render(<TicketPanel orders={orders} instrument={instrument} />);
    moreOptions();
    expect(screen.getByRole<HTMLInputElement>('checkbox', { name: 'Reduce only' }).checked).toBe(
      false,
    );
    rerender(<TicketPanel orders={orders} instrument={instrument} prefill={closePrefill} />);
    expect(screen.getByRole<HTMLInputElement>('checkbox', { name: 'Reduce only' }).checked).toBe(
      true,
    );
    fireEvent.click(screen.getByRole('button', { name: SEND }));
    expect(os.sent.at(-1)).toMatchObject({ ordType: 'market', reduceOnly: true });
    expect(screen.getByRole('button', { name: 'Limit' }).getAttribute('aria-pressed')).toBe('true');
    expect(screen.getByRole<HTMLInputElement>('checkbox', { name: 'Reduce only' }).checked).toBe(
      false,
    );
  });
});

/** A market store stand-in with one instrument and a mark a test sets. */
function fakeMarket(mark: string | null) {
  return {
    instrument: (id: number) => (id === 42 ? instrument : undefined),
    instrumentList: () => [instrument],
    top: () => null,
    trades: () => [],
    mark: () => (mark === null ? null : publishedFromWire(mark)),
    connectionState: () => 'open',
    subscribe: () => () => undefined,
    version: () => 0,
  } as unknown as MarketStore;
}

/** 2.00 long at 1505: basis 3010 USDC, realised 5, fees 1.5, uPnL 20 at the view's mark 1515. */
const row = {
  positionId: '42',
  instrument: 42,
  lots: '200',
  basis: '3010000000',
  entryPrice: '1505',
  mark: '1515',
  upnl: '20000000',
  realised: '5000000',
  fees: '1500000',
  funding: '0',
};

const collateral = (positions: object[]) => ({
  seq: '9',
  t: E,
  cash: '100000000000',
  xyz: '0',
  equity: '100000000000',
  collateral: '100000000000',
  im: '0',
  mm: '0',
  ...(positions.length === 0 ? {} : { positions }),
});

/** After a new run: the account view only, no order session and no fills. */
function newRunAccountView(positions: object[] = [row]) {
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
  s.emit(welcome('r1'));
  s.emit(welcome('r2'));
  s.emit({
    type: 'accountSnapshot',
    id: 1,
    seq: '9',
    t: E,
    orders: [],
    positions: [{ instrument: 42, lots: '200' }],
    collateral: collateral(positions),
    liquidation: null,
  });
  expect(orders.account.sessionState()).not.toBe('open');
  return { orders, s };
}

const cells = () =>
  screen.getAllByRole('row')[1]?.querySelectorAll('td') ?? ([] as unknown as NodeListOf<Element>);

describe('N10: Positions figures from the collateral view, without the order session', () => {
  it('decodes the rows of a collateral message', () => {
    const m = decodeOrder({ type: 'collateral', ...collateral([row]) });
    expect(m).toMatchObject({
      type: 'collateral',
      positions: [
        {
          positionId: '42',
          instrument: 42,
          lots: 200n,
          basis: 3010000000n,
          entryPrice: '1505',
          upnl: 20000000n,
          realised: 5000000n,
          fees: 1500000n,
          funding: 0n,
        },
      ],
    });
  });

  it('avg entry, uPnL at the mark shown and rPnL net after a new run', () => {
    const { orders } = newRunAccountView();
    render(<Positions orders={orders} market={fakeMarket('1510')} />);
    const td = [...cells()].map((c) => c.textContent);
    // Instrument, side, size, avg entry, mark, notional, uPnL, rPnL net.
    expect(td[3]).toBe('1,505.00');
    expect(td[4]).toBe('1,510.00');
    expect(td[6]).toBe('▲ +10.00'); // 2 * 1510 - 3010
    expect(td[7]).toBe('▲ +3.50'); // 5 - 1.5
    expect(cells()[3]?.getAttribute('title')).toBe('1505');
    expect(totalUnrealized(orders, fakeMarket('1510'))).toMatchObject({
      mantissa: 10000000n,
    });
  });

  it("with no mark known, the row's own uPnL", () => {
    const { orders } = newRunAccountView();
    render(<Positions orders={orders} market={fakeMarket(null)} />);
    expect(cells()[6]?.textContent).toBe('▲ +20.00');
  });

  it('a row missing, or for another size: the fills fallback ("—" with none)', () => {
    const { orders, s } = newRunAccountView([]);
    render(<Positions orders={orders} market={fakeMarket('1510')} />);
    expect(cells()[3]?.textContent).toBe('—');
    expect(cells()[7]?.textContent).toBe('—');
    // A later view with the row: the figures follow it.
    act(() => {
      s.emit({ type: 'collateral', ...collateral([{ ...row, entryPrice: '1500' }]), seq: '10' });
    });
    expect(cells()[3]?.textContent).toBe('1,500.00');
    // A row for another size is older than the position: not used.
    act(() => {
      s.emit({ type: 'collateral', ...collateral([{ ...row, lots: '100' }]), seq: '11' });
    });
    expect(cells()[3]?.textContent).toBe('—');
  });
});

describe('N11: the rPnL column says it is net of fees', () => {
  it('"rPnL net", titled net of fees', () => {
    const { orders } = newRunAccountView();
    render(<Positions orders={orders} market={fakeMarket('1510')} />);
    const th = screen.getByRole('columnheader', { name: 'rPnL net' });
    expect(th.getAttribute('title')).toBe(RPNL_NET_TITLE);
    expect(RPNL_NET_TITLE).toMatch(/net of fees, before funding/);
    expect(cells()[7]?.getAttribute('title')).toBe('3.500000 (net of fees)');
    expect(screen.getByText(/rPnL net is realized PnL minus\s+fees/)).toBeTruthy();
  });
});
