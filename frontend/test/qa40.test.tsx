// @vitest-environment jsdom
// QA batch 40 N17: after the PERP is closed with only a future open, the
// future's rPnL net is -0.0052 USDC (realised 0, fees 0.0052). Its row and
// the "open positions only" sum must read the same: money is shown at 2
// decimals, half to even (`showMoneyExact`), so -0.0052 is -0.01 in both
// (it is no tie: any round to nearest gives -0.01), and both read the same
// collateral view, in the same frame.
import { act, cleanup, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import type { MarketStore } from '../src/store/market';
import { exactRoundEven, publishedFromWire, showMoneyExact, showSignedMoney } from '../src/units';
import { Portfolio } from '../src/ui/Portfolio';
import { openPositionsRealized, SealingModal } from '../src/ui/RunStates';
import { Positions } from '../src/ui/Trading';
import { definition, FakeNet, FakeTimers } from './fake';

afterEach(cleanup);

const E = '1806048000000000000';
const PERP = 42;
const FUT = 43;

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

const base = {
  tick: publishedFromWire('0.5'),
  lot: publishedFromWire('0.01'),
  contractSize: publishedFromWire('1'),
  minQty: 1n,
  maxQty: 1000n,
  strike: publishedFromWire('0'),
  putCall: 'None',
  status: 'Active',
};
const perp = { ...base, id: PERP, symbol: 'XYZ-PERP', kind: 'Perpetual', expiry: 0n };
const future = { ...base, id: FUT, symbol: 'XYZ-F', kind: 'Future', expiry: BigInt(E) * 2n };
const fakeMarket = {
  instrument: (id: number) => (id === PERP ? perp : id === FUT ? future : undefined),
  instrumentList: () => [perp, future],
  top: () => null,
  trades: () => [],
  mark: () => publishedFromWire('1510'),
  connectionState: () => 'open',
  subscribe: () => () => undefined,
  version: () => 0,
} as unknown as MarketStore;

/** A collateral view's position row: realised and fees in quanta (6 decimals). */
const viewRow = (instrument: number, lots: string, realised: string, fees: string) => ({
  positionId: String(instrument),
  instrument,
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
  positions: rows,
});

/** The future: realised 0, fees 0.0052 (rPnL net -0.0052). */
const FUT_ROW = viewRow(FUT, '100', '0', '5200');
/** The PERP before its close: realised 1.00, fees 0.01 (+0.99). */
const PERP_ROW = viewRow(PERP, '200', '1000000', '10000');
/** The PERP after its close: flat, realised 2.00, fees 0.02. */
const PERP_FLAT = viewRow(PERP, '0', '2000000', '20000');

/** An account view after a new run: its snapshot with the collateral rows, and no fills. */
function withoutFills(positions: object[], rows: object[]) {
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
  s.emit({ ...welcome, runId: 'r1' });
  s.emit({ ...welcome, runId: 'r2' });
  s.emit({
    type: 'accountSnapshot',
    id: 1,
    seq: '9',
    t: E,
    orders: [],
    positions,
    collateral: collateral('9', rows),
    liquidation: null,
  });
  expect(orders.account.historyLoaded()).toBe(false);
  return { orders, s };
}

const summary = () =>
  screen
    .getByText(/^Realized this run/)
    .closest('p')
    ?.querySelector('[class*="num"]');
/** The rPnL net cell of each row, by the header's column. */
const rowRpnl = () => {
  const head = [...screen.getAllByRole('columnheader')].map((h) => h.textContent);
  const at = head.indexOf('rPnL net');
  return screen
    .getAllByRole('row')
    .slice(1)
    .map((r) => r.querySelectorAll('td')[at]);
};

describe('N17: the open positions sum and the rows round the same way', () => {
  it('money is half to even at 2 decimals: -0.0052 is -0.01, a tie goes to the even cent', () => {
    const v = { mantissa: -5200n, scale: 6 };
    expect(showSignedMoney(v)).toBe('-0.01');
    expect(showMoneyExact(v)).toBe('-0.01');
    expect(exactRoundEven(v, 2)).toEqual({ mantissa: -1n, scale: 2 });
    // Below half a cent it is 0.00, with no sign.
    expect(showSignedMoney({ mantissa: -4900n, scale: 6 })).toBe('0.00');
    // Ties: half to even, not away from zero.
    expect(showSignedMoney({ mantissa: -5000n, scale: 6 })).toBe('0.00');
    expect(showSignedMoney({ mantissa: -15000n, scale: 6 })).toBe('-0.02');
    expect(showSignedMoney({ mantissa: 85000n, scale: 6 })).toBe('+0.08');
  });

  it('only the future open: its row and the sum both read ▼ -0.01, the exact value in each title', () => {
    const { orders } = withoutFills(
      [
        { instrument: PERP, lots: '0' },
        { instrument: FUT, lots: '100' },
      ],
      [PERP_FLAT, FUT_ROW],
    );
    expect(openPositionsRealized(orders, fakeMarket)).toEqual({ mantissa: -5200n, scale: 6 });
    render(<Positions orders={orders} market={fakeMarket} />);
    const cells = rowRpnl();
    expect(cells.map((c) => c?.textContent)).toEqual(['▼ -0.01']);
    expect(cells[0]?.getAttribute('title')).toBe('-0.005200 (net of fees)');
    expect(summary()?.textContent).toBe('▼ -0.01 USDC');
    expect(summary()?.getAttribute('title')).toMatch(/^-0\.005200: Open positions only/);
    // Painted as a loss in both, as the text says.
    expect(summary()?.className).toMatch(/sell/);
    expect(cells[0]?.className).toMatch(/sell/);
  });

  it('closing the PERP: at each frame (position, then collateral view) the sum is the rows', () => {
    const { orders, s } = withoutFills(
      [
        { instrument: PERP, lots: '200' },
        { instrument: FUT, lots: '100' },
      ],
      [PERP_ROW, FUT_ROW],
    );
    render(<Positions orders={orders} market={fakeMarket} />);
    expect(rowRpnl().map((c) => c?.textContent)).toEqual(['▲ +0.99', '▼ -0.01']);
    // 0.99 - 0.0052 = 0.9848.
    expect(summary()?.textContent).toBe('▲ +0.98 USDC');
    // The PERP's position goes flat first; the view still has its old row.
    act(() => {
      s.emit({ type: 'position', seq: '10', t: E, instrument: PERP, lots: '0' });
    });
    expect(rowRpnl().map((c) => c?.textContent)).toEqual(['▼ -0.01']);
    expect(summary()?.textContent).toBe('▼ -0.01 USDC');
    // Then the view of the close.
    act(() => {
      s.emit({ type: 'collateral', ...collateral('10', [PERP_FLAT, FUT_ROW]) });
    });
    expect(rowRpnl().map((c) => c?.textContent)).toEqual(['▼ -0.01']);
    expect(summary()?.textContent).toBe('▼ -0.01 USDC');
  });

  it('the view first, then the position: no frame where the two disagree', () => {
    const { orders, s } = withoutFills(
      [
        { instrument: PERP, lots: '200' },
        { instrument: FUT, lots: '100' },
      ],
      [PERP_ROW, FUT_ROW],
    );
    render(<Positions orders={orders} market={fakeMarket} />);
    // The view of the close before the position: the PERP's row is for
    // another size, so the sum is unknown ("n/a", QA 41), never a part sum.
    act(() => {
      s.emit({ type: 'collateral', ...collateral('10', [PERP_FLAT, FUT_ROW]) });
    });
    expect(summary()?.textContent).toBe('n/a');
    act(() => {
      s.emit({ type: 'position', seq: '10', t: E, instrument: PERP, lots: '0' });
    });
    expect(rowRpnl().map((c) => c?.textContent)).toEqual(['▼ -0.01']);
    expect(summary()?.textContent).toBe('▼ -0.01 USDC');
  });
});

/** Both streams after a new run, only the future open, no fills: for the Portfolio and the seal. */
function bothWithoutFills(futRow: object = FUT_ROW) {
  const net = new FakeNet();
  const options = { url: 'u', token: 't', socket: net.factory, timers: new FakeTimers() };
  const market = new MarketClient(options);
  const orders = new OrdersClient(options);
  market.start();
  const ms = net.last();
  orders.start();
  const os = net.last();
  ms.open();
  ms.emit({ ...welcome, runId: 'r2' });
  ms.emit(definition(PERP, 'XYZ-PERP', 'Perpetual', 1));
  ms.emit(definition(FUT, 'XYZ-F', 'Future', 2, { expiry: String(BigInt(E) * 2n) }));
  os.open();
  os.emit({ ...welcome, runId: 'r1' });
  os.emit({ ...welcome, runId: 'r2' });
  os.emit({
    type: 'accountSnapshot',
    id: 1,
    seq: '9',
    t: E,
    orders: [],
    positions: [
      { instrument: PERP, lots: '0' },
      { instrument: FUT, lots: '100' },
    ],
    collateral: collateral('9', [PERP_FLAT, futRow]),
    liquidation: null,
  });
  return { market, orders, ms };
}

describe('N17: the Portfolio card and the sealing tile read -0.01 too', () => {
  it('the Portfolio card and its rows', () => {
    const { market, orders } = bothWithoutFills();
    render(<Portfolio market={market} orders={orders} phase="live" onClose={() => {}} />);
    const card = screen.getByText('Realized · run').closest('div');
    expect(card?.textContent).toMatch(/-0\.01Derived · open positions only$/);
    expect(card?.getAttribute('title')).toMatch(/^exact -0\.005200: /);
    expect(rowRpnl().map((c) => c?.textContent)).toEqual(['▼ -0.01']);
  });

  it('the sealing tile', () => {
    const { market, orders, ms } = bothWithoutFills();
    act(() => {
      ms.emit({ type: 'runEnded', feedSeq: '5', releaseT: '5000' });
    });
    render(<SealingModal market={market} orders={orders} selected={null} />);
    const value = screen.getByText('rPnL, open positions only').nextSibling as HTMLElement;
    expect(value.textContent).toBe('-0.01');
    expect(value.querySelector('span')?.className ?? value.className).toMatch(/sell/);
  });

  it('the sealing tile is painted by the value shown: -0.0049 reads 0.00 and is not a loss', () => {
    const { market, orders, ms } = bothWithoutFills(viewRow(FUT, '100', '0', '4900'));
    act(() => {
      ms.emit({ type: 'runEnded', feedSeq: '5', releaseT: '5000' });
    });
    render(<SealingModal market={market} orders={orders} selected={null} />);
    const value = screen.getByText('rPnL, open positions only').nextSibling as HTMLElement;
    expect(value.textContent).toBe('0.00');
    const span = value.querySelector('span') ?? value;
    expect(span.className).not.toMatch(/sell/);
    expect(span.getAttribute('title')).toBe('-0.004900');
  });
});
