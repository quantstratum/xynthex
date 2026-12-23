// @vitest-environment jsdom
// XM8-14: the UI states of the ticket preview, the Fee column, the OI
// column and the liquidation price.
import { act, cleanup, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { OrdersClient } from '../src/client/orders';
import type { Instrument, MarketStore } from '../src/store/market';
import { publishedFromWire } from '../src/units';
import { OiCell } from '../src/ui/OptionsChain';
import { LiquidationPrice, TicketPreview } from '../src/ui/TicketPreview';
import { Fills } from '../src/ui/Trading';
import { FakeNet, FakeTimers, type FakeSocket } from './fake';

afterEach(cleanup);

const E = '1806048000000000000';
const M2 = {
  fees: {
    linear: { basis: 'notional', makerBps: '-1', takerBps: '5' },
    option: { basis: 'underlyingCapped', cap: '0.125', makerBps: '3', takerBps: '3' },
  },
  margin: { imRate: '0.10', mmRate: '0.05', optFloor: '0.10', optIm: '0.15', rule: 'xynthex-m2/1' },
};
const PM = {
  fees: {
    linear: { basis: 'notional', makerBps: '-1', takerBps: '5' },
    option: { basis: 'underlyingCapped', cap: '0.125', makerBps: '3', takerBps: '3' },
  },
  margin: {
    imRate: '0.10',
    mmRate: '0.05',
    optFloor: '0.10',
    optIm: '0.15',
    pm: {
      imPriceMoves: ['-0.10', '-0.05', '0', '0.05', '0.10'],
      linearSpreadFloorIm: '0.01',
      linearSpreadFloorMm: '0.005',
      mmPriceMoves: ['-0.05', '-0.025', '0', '0.025', '0.05'],
      shortOptionFloorIm: '0.01',
      shortOptionFloorMm: '0.005',
      volMoves: ['-0.25', '0', '0.25'],
    },
    rule: 'xynthex-scenario-pm/1',
  },
};

const spec = (id: number, kind: string, extra: object = {}) =>
  ({
    id,
    symbol: `I${String(id)}`,
    kind,
    tick: publishedFromWire('0.01'),
    lot: publishedFromWire('1'),
    contractSize: publishedFromWire('1'),
    minQty: 1n,
    maxQty: 1000n,
    expiry: 0n,
    strike: publishedFromWire('0'),
    putCall: 'None',
    status: 'Active',
    ...extra,
  }) as unknown as Instrument;
const PERP = spec(1, 'Perpetual');
const FUT = spec(2, 'Future');
const CALL = spec(3, 'Option', {
  strike: publishedFromWire('100'),
  putCall: 'Call',
  contractSize: publishedFromWire('0.1'),
});
const specs = new Map([PERP, FUT, CALL].map((i) => [i.id, i]));
const marks = new Map([
  [1, '100'],
  [2, '98'],
  [3, '5'],
]);
const market = {
  instrument: (id: number) => specs.get(id),
  mark: (id: number) => {
    const m = marks.get(id);
    return m === undefined ? null : publishedFromWire(m);
  },
  indexValue: () => ({ value: publishedFromWire('100'), stale: false, eventT: 1n }),
  subscribe: () => () => undefined,
  version: () => 0,
} as unknown as MarketStore;

function setup(economics?: object): { orders: OrdersClient; s: FakeSocket } {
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
    ...(economics === undefined ? {} : { economics }),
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
  return { orders, s };
}

function collateral(s: FakeSocket, seq: string, c: string, mm: string) {
  s.emit({
    type: 'collateral',
    seq,
    t: E,
    cash: c,
    xyz: '0',
    equity: c,
    collateral: c,
    im: '0',
    mm,
  });
}

function ticket(orders: OrdersClient, i = PERP, price = '100', qty = '1') {
  return render(
    <TicketPreview
      account={orders.account}
      market={market}
      i={i}
      side="buy"
      ordType="limit"
      price={price}
      qty={qty}
    />,
  );
}

describe('the ticket preview', () => {
  it('waits for the session before the welcome', () => {
    const net = new FakeNet();
    const orders = new OrdersClient({
      url: 'u',
      token: 't',
      socket: net.factory,
      timers: new FakeTimers(),
    });
    orders.start();
    ticket(orders);
    expect(screen.getByText('Waiting for the session')).toBeTruthy();
    expect(screen.queryByText('Not published')).toBeNull();
  });

  it('says "Not published" after a welcome without economics', () => {
    const { orders } = setup();
    ticket(orders);
    expect(screen.getByText('Not published')).toBeTruthy();
  });

  it('shows the fee, the margin, the collateral after and the max size', () => {
    // The vector case "m2 perp open": 15 USDC, buy 1 at 100.
    const { orders, s } = setup(M2);
    act(() => {
      collateral(s, '2', '15000000', '0');
    });
    ticket(orders);
    expect(screen.getByText('0.05 USDC')).toBeTruthy();
    expect(screen.getByText('10.00 USDC')).toBeTruthy();
    expect(screen.getByText('14.95 USDC')).toBeTruthy();
    // The size leaves the cushion of QA N44, and says so.
    expect(screen.getByText('Max size').nextSibling?.textContent).toBe('1 · 1% kept');
  });

  it('labels the figures of a cash-funded buy its cash refuses as cash', () => {
    // A call bought from flat is cash-funded: 1 at 5 with a contract of
    // 0.1 costs 0.50 USDC and its fee; the account holds 0.10 USDC.
    const { orders, s } = setup(M2);
    act(() => {
      collateral(s, '2', '100000', '0');
    });
    ticket(orders, CALL, '5', '1');
    expect(screen.getByText('Cash needed')).toBeTruthy();
    expect(screen.getByText('Cash')).toBeTruthy();
    expect(screen.queryByText('Initial margin')).toBeNull();
    expect(screen.queryByText('Collateral after')).toBeNull();
    expect(screen.getByText('Cash').nextSibling?.textContent).toBe('0.10 USDC · short');
  });

  it('keeps the margin labels for an admitted cash-funded buy', () => {
    const { orders, s } = setup(M2);
    act(() => {
      collateral(s, '2', '15000000', '0');
    });
    ticket(orders, CALL, '5', '1');
    expect(screen.getByText('Initial margin')).toBeTruthy();
    expect(screen.queryByText('Cash needed')).toBeNull();
  });

  it('says "Reduce only" for an account below maintenance', () => {
    const { orders, s } = setup(M2);
    act(() => {
      s.emit({ type: 'position', seq: '2', t: E, instrument: 1, lots: '1' });
      collateral(s, '3', '4000000', '5000000');
    });
    ticket(orders);
    expect(screen.getByText('Reduce only')).toBeTruthy();
    expect(screen.queryByText('0.00 USDC')).toBeNull();
  });

  it('shows the loss a reducing order cannot pay (QA N32)', () => {
    // Short 1 at 100 with 4 USDC: buying it back at 105 loses 5 USDC and
    // pays 5 bps of 105.
    const { orders, s } = setup({ ...M2, margin: { ...M2.margin, rule: 'xynthex-m2/4' } });
    act(() => {
      s.emit({ type: 'position', seq: '2', t: E, instrument: 1, lots: '-1' });
      collateral(s, '3', '4000000', '5000000');
    });
    ticket(orders, PERP, '105');
    expect(screen.getByText('Loss and fee').nextSibling?.textContent).toBe('5.05 USDC');
    expect(screen.getByText('Collateral').nextSibling?.textContent).toBe('4.00 USDC · short');
    expect(screen.queryByText('Initial margin')).toBeNull();
  });

  it('leaves the margin of a portfolio with options to the venue (scenario rule)', () => {
    const { orders, s } = setup(PM);
    act(() => {
      s.emit({ type: 'position', seq: '2', t: E, instrument: 3, lots: '-1' });
      collateral(s, '3', '30000000', '1000000');
    });
    ticket(orders);
    expect(
      screen.getByText('Margin: computed by the venue (portfolio holds options)'),
    ).toBeTruthy();
    expect(screen.queryByText('Initial margin')).toBeNull();
  });
});

describe('the liquidation price', () => {
  it('is an estimate for a lone perpetual position', () => {
    const { orders, s } = setup(M2);
    act(() => {
      s.emit({ type: 'position', seq: '2', t: E, instrument: 1, lots: '1' });
      collateral(s, '3', '15000000', '5000000');
    });
    render(<LiquidationPrice account={orders.account} market={market} only={1} />);
    // 15 + (x - 100) = 0.05 x: x = 89.4737, shown at the tick.
    expect(screen.getByText('89.47 est.')).toBeTruthy();
  });

  it('is "—" with a reason beside another margined position', () => {
    const { orders, s } = setup(M2);
    act(() => {
      s.emit({ type: 'position', seq: '2', t: E, instrument: 1, lots: '1' });
      s.emit({ type: 'position', seq: '3', t: E, instrument: 3, lots: '-1' });
      collateral(s, '4', '15000000', '5000000');
    });
    render(<LiquidationPrice account={orders.account} market={market} />);
    const dash = screen.getByText('—');
    expect(dash.getAttribute('title')).toMatch(/one futures or perpetual position held alone/);
  });
});

describe('the Fee column', () => {
  const fill = (acctSeq: string, fee: string | undefined) => ({
    type: 'fill',
    acctSeq,
    seq: acctSeq,
    index: 0,
    t: E,
    session: 3,
    replayed: false,
    orderId: acctSeq,
    clOrdId: acctSeq,
    instrument: 2,
    side: 'buy',
    cumQty: '1',
    cumCash: '-9800000',
    leaves: '0',
    status: 'filled',
    tradeId: acctSeq,
    liquidity: 'maker',
    price: '9800',
    qty: '1',
    ...(fee === undefined ? {} : { fee }),
  });

  it('shows a fee, a rebate and "—" for a fill without one', () => {
    const { orders, s } = setup(M2);
    act(() => {
      s.emit(fill('10', '-980'));
      s.emit(fill('11', '4900'));
      s.emit(fill('12', undefined));
    });
    render(<Fills orders={orders} market={market} wide />);
    expect(screen.getByTitle('-0.000980 USDC (rebate)')).toBeTruthy();
    expect(screen.getByTitle('0.004900 USDC')).toBeTruthy();
    expect(screen.getByTitle('This server sends no fee per fill').textContent).toBe('—');
  });
});

describe('the OI column', () => {
  it('shows the open interest in lots, "—" before the feed sends one', () => {
    render(
      <table>
        <tbody>
          <tr>
            <OiCell oi={12n} lot={publishedFromWire('0.1')} />
            <OiCell oi={null} lot={publishedFromWire('0.1')} />
          </tr>
        </tbody>
      </table>,
    );
    expect(screen.getByText('1.2')).toBeTruthy();
    expect(screen.getByTitle('No open interest from the feed yet').textContent).toBe('—');
  });
});
