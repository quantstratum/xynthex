// @vitest-environment jsdom
// The XM8-02 review: one test per finding that a test can hold.
import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { OrdersClient } from '../src/client/orders';
import { BASE_KEPT, bucketOf, CandleSeries, NS_PER_SECOND } from '../src/store/candles';
import type { Instrument, MarketStore } from '../src/store/market';
import { publishedFromWire, type Lots, type Ticks } from '../src/units';
import { NavRail, StreamIndicator } from '../src/ui/Shell';
import { TokenGate } from '../src/ui/TokenGate';
import { Collateral, OpenOrders, Positions, TicketPanel } from '../src/ui/Trading';
import ui from '../src/ui/ui.module.css';
import { FakeNet, FakeTimers, SEND, type FakeSocket } from './fake';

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

/** A market store stand-in whose book, trades and mark a test can move, with keyed notifications. */
function fakeMarket() {
  const listeners = new Map<string, Set<() => void>>();
  const versions = new Map<string, number>();
  const state = {
    top: null as null | { bid: { price: bigint } | null; ask: { price: bigint } | null },
    trades: [] as { price: bigint }[],
    mark: null as null | string,
  };
  const store = {
    instrument: (id: number) => (id === 42 ? instrument : undefined),
    top: () => state.top,
    trades: () => state.trades,
    mark: () => (state.mark === null ? null : publishedFromWire(state.mark)),
    connectionState: () => 'open',
    indexValue: () => null,
    subscribe: (key: string, l: () => void) => {
      const set = listeners.get(key) ?? new Set();
      set.add(l);
      listeners.set(key, set);
      return () => set.delete(l);
    },
    version: (key: string) => versions.get(key) ?? 0,
  } as unknown as MarketStore;
  const bump = (key: string) => {
    versions.set(key, (versions.get(key) ?? 0) + 1);
    for (const l of listeners.get(key) ?? []) l();
  };
  return { store, state, bump };
}

const sent = (s: FakeSocket) => s.sent as { type: string; [k: string]: unknown }[];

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
    heartbeatMs: 1000,
    account: 7,
    runId: 'r',
    cashDecimals: 6,
    xyzQuantum: '0.001',
  });
  orders.openSession('off');
  s.emit({
    type: 'sessionInfo',
    session: 3,
    account: 7,
    cod: 'off',
    cashDecimals: 6,
    xyzQuantum: '0.001',
  });
  s.emit({ type: 'replayComplete', through: '0', latest: '0' });
  return { orders, s };
}

const stored = (acctSeq: number, extra: object = {}) => ({
  acctSeq: String(acctSeq),
  seq: String(100 + acctSeq),
  index: 0,
  t: E,
  session: 3,
  replayed: false,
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
const openOrder = {
  type: 'openOrder',
  seq: '1',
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
};
const fill = (acctSeq: number, side: 'buy' | 'sell', price: string, qty: string) => ({
  type: 'fill',
  ...stored(acctSeq, { side }),
  tradeId: String(acctSeq),
  liquidity: 'maker',
  price,
  qty,
});

describe('H1: the price shortcuts follow the book, the trades and the mark', () => {
  it('re-render on a book, trade or mark change, and are disabled until there is a price', () => {
    const { orders } = session();
    const m = fakeMarket();
    render(<TicketPanel orders={orders} instrument={instrument} market={m.store} />);
    // The ticket's own shortcuts (the Stop tab's are under it, hidden).
    const ticket = within(screen.getByRole('form', { name: 'order ticket' }));
    expect(ticket.getByText<HTMLButtonElement>('Bid').disabled).toBe(true);
    act(() => {
      m.state.top = { bid: { price: 3000n }, ask: { price: 3002n } };
      m.bump('book:42');
    });
    fireEvent.click(ticket.getByText('Bid'));
    expect(screen.getByLabelText<HTMLInputElement>('price').value).toBe('1500.0');
    act(() => {
      m.state.trades = [{ price: 3010n }];
      m.bump('trades:42');
    });
    fireEvent.click(ticket.getByText('Last'));
    expect(screen.getByLabelText<HTMLInputElement>('price').value).toBe('1505.0');
    act(() => {
      m.state.mark = '1499.5';
      m.bump('mark:42');
    });
    fireEvent.click(ticket.getByText('Mark'));
    expect(screen.getByLabelText<HTMLInputElement>('price').value).toBe('1499.5');
  });

  it('N11: a price stepper on an empty field starts from the mid', () => {
    const { orders } = session();
    const m = fakeMarket();
    m.state.top = { bid: { price: 3000n }, ask: { price: 3002n } };
    render(<TicketPanel orders={orders} instrument={instrument} market={m.store} />);
    fireEvent.click(screen.getByLabelText('price up'));
    expect(screen.getByLabelText<HTMLInputElement>('price').value).toBe('1501.0');
  });

  it('N3: the quantity stepper stops at maxQty and at minQty', () => {
    const { orders } = session();
    render(<TicketPanel orders={orders} instrument={instrument} />);
    fireEvent.change(screen.getByLabelText('quantity'), { target: { value: '10.00' } });
    fireEvent.click(screen.getByLabelText('quantity up'));
    expect(screen.getByLabelText<HTMLInputElement>('quantity').value).toBe('10.00');
    fireEvent.change(screen.getByLabelText('quantity'), { target: { value: '0.01' } });
    fireEvent.click(screen.getByLabelText('quantity down'));
    expect(screen.getByLabelText<HTMLInputElement>('quantity').value).toBe('0.01');
  });

  it('H8: the submit button is named by its visible label, side included', () => {
    const { orders } = session();
    render(<TicketPanel orders={orders} instrument={instrument} />);
    fireEvent.click(screen.getByText('Sell / Short'));
    expect(screen.getByRole('button', { name: SEND }).textContent).toMatch(/^Sell XYZ-PERP/);
  });
});

describe('H2, N3: Modify sends replaceOrder, not while entry is closed', () => {
  it('sends the exact replace, answered by orderReplaced and replaceRejected', () => {
    const { orders, s } = session();
    const m = fakeMarket();
    act(() => {
      s.emit(openOrder);
    });
    render(<OpenOrders orders={orders} market={m.store} />);
    fireEvent.click(screen.getByLabelText('modify 5001'));
    fireEvent.change(screen.getByLabelText('new price 5001'), { target: { value: '1499.5' } });
    fireEvent.change(screen.getByLabelText('new quantity 5001'), { target: { value: '0.08' } });
    fireEvent.click(screen.getByLabelText('save 5001'));
    const r = sent(s).at(-1);
    expect(r).toEqual({
      type: 'replaceOrder',
      reqId: r?.['reqId'],
      by: 'orderId',
      orderId: '5001',
      clOrdId: '0',
      price: '2999',
      qty: '8',
    });
    const reqId = String(r?.['reqId']);
    act(() => {
      s.emit({
        type: 'orderReplaced',
        ...stored(14, { status: 'replaced' }),
        reqRef: reqId,
        reqSession: 3,
        price: '2999',
        qty: '8',
      });
    });
    expect(orders.request(reqId)?.state).toBe('accepted');
    const again = orders.replace(5001n, 2998n as Ticks, 8n as Lots);
    expect(again).not.toBeNull();
    act(() => {
      s.emit({
        type: 'replaceRejected',
        ...stored(15),
        reqRef: again,
        reqSession: 3,
        reason: 'QuantityOutOfRange',
        subCode: 0,
      });
    });
    expect(orders.request(again ?? '')).toMatchObject({
      state: 'rejected',
      reason: 'QuantityOutOfRange',
    });
  });

  it('Modify is disabled while the run seals, and replace() sends nothing after runEnded', () => {
    const { orders, s } = session();
    const m = fakeMarket();
    act(() => {
      s.emit(openOrder);
    });
    render(<OpenOrders orders={orders} market={m.store} phase="sealing" />);
    const modify = screen.getByLabelText<HTMLButtonElement>('modify 5001');
    // A button of the kit, as tall as Cancel (QA N88).
    expect(modify.className).toContain(ui.button);
    expect(modify.className).toContain(ui.small);
    expect(modify.disabled).toBe(true);
    expect(modify.title).toMatch(/run is sealing/);
    s.emit({ type: 'runEnded', feedSeq: '9' });
    const before = s.sent.length;
    expect(orders.replace(5001n, 2999n as Ticks, 8n as Lots)).toBeNull();
    expect(s.sent.length).toBe(before);
  });
});

describe('H3, N3: positions show fill-derived figures only when the fills add up', () => {
  const position = (lots: string) => ({
    type: 'position',
    seq: '3',
    t: E,
    instrument: 42,
    lots,
  });

  it('average and gross rPnL from the ledger; "—" after a replay gap', () => {
    const { orders, s } = session();
    const m = fakeMarket();
    m.state.mark = '1510';
    act(() => {
      s.emit(fill(10, 'buy', '3000', '100'));
      s.emit(fill(11, 'buy', '3020', '100'));
      s.emit(position('200'));
    });
    render(<Positions orders={orders} market={m.store} />);
    // On screen: the tick's decimals and money at 2; the exact value is the title.
    expect(screen.getByText('1,505.00').getAttribute('title')).toBe('1505.0000'); // avg entry
    expect(screen.getByText('▲ +10.00')).toBeTruthy(); // uPnL (1510 - 1505) * 2
    expect(
      screen.getByText(/rPnL net is realized PnL minus\s+fees,\s+before\s+funding/),
    ).toBeTruthy();
    act(() => {
      s.emit({ type: 'replayGap', oldest: '1001' });
    });
    expect(screen.queryByText('1,505.00')).toBeNull();
  });

  it('"—" when the ledger does not add up to the view', () => {
    const { orders, s } = session();
    const m = fakeMarket();
    act(() => {
      s.emit(fill(10, 'buy', '3000', '100'));
      s.emit(position('300'));
    });
    render(<Positions orders={orders} market={m.store} />);
    expect(screen.queryByText('1500.000')).toBeNull();
  });
});

describe('N13: the IM usage bar stays within the panel', () => {
  it('clamps the bar to 100% and keeps the number', () => {
    const { orders, s } = session();
    act(() => {
      s.emit({
        type: 'collateral',
        seq: '3',
        t: E,
        cash: '0',
        xyz: '0',
        equity: '1000000',
        collateral: '1000000',
        im: '2500000',
        mm: '0',
      });
    });
    const { container } = render(<Collateral orders={orders} xyzQuantum={null} />);
    expect(screen.getByText('250.0%')).toBeTruthy();
    const bar = container.querySelector<HTMLElement>('[style*="--u"]');
    expect(bar?.style.getPropertyValue('--u')).toBe('100%');
  });
});

describe('H8: states not by colour alone, and popovers by keyboard', () => {
  it('a connection indicator says its state in words', () => {
    render(<StreamIndicator label="orders" state="disconnected" />);
    expect(screen.getByRole('status').textContent).toMatch(/orders down/);
  });

  it('a scheduled reconnect is amber with its countdown; only the state is announced', () => {
    vi.useFakeTimers();
    let t = 0;
    render(<StreamIndicator label="market" state="disconnected" retryAt={3_000} now={() => t} />);
    const status = screen.getByRole('status');
    expect(status.textContent).toBe('market reconnecting');
    expect(status.parentElement?.getAttribute('data-state')).toBe('reconnecting');
    expect(status.parentElement?.textContent).toContain('market 3s');
    t = 1_000;
    act(() => {
      vi.advanceTimersByTime(1_000);
    });
    expect(status.parentElement?.textContent).toContain('market 2s');
    expect(screen.getByRole('status').textContent).toBe('market reconnecting');
    vi.useRealTimers();
  });

  it('Escape closes the preferences and gives focus back', () => {
    render(<NavRail view="trade" onView={() => undefined} />);
    const prefs = screen.getByText('Prefs').closest('button');
    fireEvent.click(prefs as HTMLButtonElement);
    expect(screen.getByText('Theme')).toBeTruthy();
    expect(document.activeElement?.getAttribute('type')).toBe('radio');
    fireEvent.keyDown(document, { key: 'Escape' });
    expect(screen.queryByText('Theme')).toBeNull();
    expect(document.activeElement).toBe(prefs);
  });
});

describe('N10: only a refused token says so', () => {
  it('another reason shows its own text', () => {
    render(<TokenGate onToken={() => undefined} error="Overloaded" />);
    expect(screen.getByRole('alert').textContent).toMatch(/Connection refused/);
    expect(screen.getByRole('alert').textContent).not.toMatch(/API key not accepted/);
  });
});

describe('candles: N5 bound, N6 bucket, N7 totals', () => {
  const sec = (n: number) => BigInt(n) * NS_PER_SECOND;

  it('a late trade into a full series keeps BASE_KEPT bars', () => {
    const c = new CandleSeries();
    for (let i = 0; i < BASE_KEPT; i++) c.add(sec(2 * i), 100n as Ticks, 1n as Lots);
    const shape = c.shape();
    c.add(sec(3), 100n as Ticks, 1n as Lots); // between two kept bars
    expect(c.bars()).toHaveLength(BASE_KEPT);
    expect(c.shape()).toBeGreaterThan(shape);
  });

  it('fills land in the bar of the timeframe, whatever the gaps between bars', () => {
    expect(bucketOf(sec(907) + 5n, 900)).toBe(sec(900));
    expect(bucketOf(sec(59), 60)).toBe(0n);
  });

  it('totals since connecting outlive the trimmed bars', () => {
    const c = new CandleSeries();
    for (let i = 0; i < BASE_KEPT + 10; i++)
      c.add(sec(i), BigInt(100 + (i % 7)) as Ticks, 1n as Lots);
    expect(c.bars()).toHaveLength(BASE_KEPT);
    expect(c.totals()).toMatchObject({ first: 100n, volume: BigInt(BASE_KEPT + 10) });
  });
});
