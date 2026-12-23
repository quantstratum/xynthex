// @vitest-environment jsdom
// QA round 24, item 85: a Market ticket's IM · Fee breakdown showed Est.
// fee, Initial margin, Collateral after and Max size as "—" while Limit
// filled them in. They now come from the book walk's average price (a
// whole tick against the order) and filled quantity, through the same
// functions as Limit; "—" only when the side is empty or not live.
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import type { Instrument } from '../src/store/market';
import { bookDepth, walkBook, walkPrice } from '../src/store/pnl';
import { admission, maxSize, maxSizeBy, type PreviewAccount } from '../src/store/preview';
import { marketMaxSize, marketTerms, previewAccount, previewEnv } from '../src/ui/TicketPreview';
import { TicketPanel } from '../src/ui/Trading';
import { exact, publishedFromWire } from '../src/units';
import { definition, FakeNet, FakeTimers, released } from './fake';

afterEach(cleanup);

const E = '1806048000000000000';
const M2 = {
  fees: {
    linear: { basis: 'notional', makerBps: '-1', takerBps: '5' },
    option: { basis: 'underlyingCapped', cap: '0.125', makerBps: '3', takerBps: '3' },
  },
  margin: { imRate: '0.10', mmRate: '0.05', optFloor: '0.10', optIm: '0.15', rule: 'xynthex-m2/1' },
};
const welcome = {
  type: 'welcome',
  protocol: 1,
  feed: 1,
  heartbeatMs: 0,
  account: 7,
  runId: 'r',
  cashDecimals: 6,
  xyzQuantum: '0.001',
  economics: M2,
};
const sessionInfo = {
  type: 'sessionInfo',
  session: 3,
  account: 7,
  cod: 'on',
  cashDecimals: 6,
  xyzQuantum: '0.001',
};

const PERP = 6;
const FUT = 5;
const OPT = 100;
type Level = { side: string; price: string; qty: string };

/** Asks: 2 at 100.00 and 5 at 101.00 (ticks of 0.01); no bids. */
const ASKS: Level[] = [
  { side: 'ask', price: '10000', qty: '2' },
  { side: 'ask', price: '10100', qty: '5' },
];

/**
 * A ticket on one instrument with `levels` in its book, the mark at 100,
 * the index at 100 and `collateral` USDC in the account view.
 */
function ticket(
  kind: 'Perpetual' | 'Future' | 'Option',
  levels: readonly Level[],
  collateral = '1000000000',
) {
  const net = new FakeNet();
  const options = { url: 'u', token: 't', socket: net.factory, timers: new FakeTimers() };
  const market = new MarketClient(options);
  const orders = new OrdersClient(options);
  market.start();
  const ms = net.last();
  orders.start();
  const os = net.last();
  ms.open();
  ms.emit(welcome);
  const id = kind === 'Perpetual' ? PERP : kind === 'Future' ? FUT : OPT;
  ms.emit(
    definition(
      id,
      kind === 'Option' ? 'XYZ-20270105-100-C' : kind === 'Future' ? 'XYZ-20270108' : 'XYZ-PERP',
      kind,
      1,
      kind === 'Option'
        ? { tick: '0.01', lot: '1', contractSize: '0.1', expiry: E, strike: '100', putCall: 'Call' }
        : { tick: '0.01', lot: '1', ...(kind === 'Future' ? { expiry: E } : {}) },
    ),
  );
  market.watchInstrument(id);
  market.watch('reference');
  ms.emit({
    type: 'bookSnapshot',
    ...released(2),
    instrument: id,
    instSeq: '1',
    part: 0,
    lastPart: true,
    levels,
  });
  ms.emit({
    type: 'mark',
    ...released(3),
    instrument: id,
    instSeq: '2',
    eventT: '1',
    value: kind === 'Option' ? '5' : '100',
  });
  ms.emit({
    type: 'refSnapshot',
    ...released(4),
    refSeq: '4',
    index: { eventT: '1', value: '100', stale: false },
    forwards: [],
    fixings: [],
  });
  os.open();
  os.emit(welcome);
  orders.openSession('on');
  os.emit(sessionInfo);
  os.emit({
    type: 'collateral',
    seq: '2',
    t: E,
    cash: collateral,
    xyz: '0',
    equity: collateral,
    collateral,
    im: '0',
    mm: '0',
  });
  render(
    <TicketPanel
      orders={orders}
      instrument={market.store.instrument(id) as Instrument}
      market={market.store}
    />,
  );
  fireEvent.click(screen.getByText('IM · Fee'));
  return { market, orders, ms, os, id };
}

const cell = (label: string) => screen.getByText(label).parentElement?.lastElementChild;
const text = (label: string) => cell(label)?.textContent;
const qty = (v: string) => {
  fireEvent.change(screen.getByLabelText('quantity'), { target: { value: v } });
};
const limit = (price: string, q: string) => {
  fireEvent.click(screen.getByText('Limit'));
  fireEvent.change(screen.getByLabelText('price'), { target: { value: price } });
  qty(q);
};
const ROWS = ['Est. fee', 'Initial margin', 'Collateral after', 'Max size'] as const;
const marketLabel = (r: (typeof ROWS)[number]) => (r === 'Est. fee' ? r : `${r} (est.)`);

describe('85: the walked price and the depth', () => {
  const i = {
    tick: publishedFromWire('0.01'),
    lot: publishedFromWire('1'),
    contractSize: publishedFromWire('1'),
  };
  const levels = [
    { price: 10000n, qty: 2n },
    { price: 10100n, qty: 5n },
  ];

  it('rounds the average to a whole tick against the order', () => {
    // 2 x 10000 + 1 x 10100 = 30100 over 3: 10033.33 ticks.
    const w = walkBook(levels, 3n, i);
    expect(w?.ticks).toBe(30100n);
    expect(w && walkPrice(w, true)).toBe(10034n);
    expect(w && walkPrice(w, false)).toBe(10033n);
    // An exact average is the average for both sides.
    const two = walkBook(levels, 2n, i);
    expect(two && walkPrice(two, true)).toBe(10000n);
    expect(two && walkPrice(two, false)).toBe(10000n);
  });

  it('adds up what a side holds', () => {
    expect(bookDepth(levels)).toBe(7n);
    expect(bookDepth([])).toBe(0n);
    expect(bookDepth(undefined)).toBe(0n);
  });

  it('is the limit maxSize when the price does not depend on the size', () => {
    const env = {
      economics: M2,
      cashDecimals: 6,
      spec: () => ({
        id: 1,
        kind: 'Perpetual',
        tick: i.tick,
        lot: i.lot,
        contractSize: i.contractSize,
      }),
      prices: { index: null, mark: () => exact(publishedFromWire('100')) },
    } as unknown as Parameters<typeof maxSize>[0];
    const acct: PreviewAccount = {
      cash: 25_000_000n,
      xyz: 0n,
      collateral: 25_000_000n,
      equity: 25_000_000n,
      mm: 0n,
      im: 0n,
      positions: new Map(),
      resting: [],
    };
    const order = { instrument: 1, side: 'buy' as const, price: 10000n };
    expect(maxSizeBy(env, acct, order, 1000n, () => 10000n)).toBe(maxSize(env, acct, order, 1000n));
    // Each size at its own price: the brute-force largest admitted size.
    const priceOf = (n: bigint) => {
      const w = walkBook(levels, n, i);
      return w === null || w.filled !== n ? null : walkPrice(w, true);
    };
    let brute = 0n;
    for (let n = 1n; n <= 7n; n++) {
      const a = admission(env, acct, {
        instrument: 1,
        side: 'buy',
        price: priceOf(n) as bigint,
        qty: n,
      });
      if (typeof a === 'object' && a.admitted) brute = n;
    }
    expect(maxSizeBy(env, acct, { instrument: 1, side: 'buy' }, 7n, priceOf)).toBe(brute);
    expect(brute).toBeGreaterThan(0n);
    expect(brute).toBeLessThan(7n);
  });
});

describe('85: a market perpetual ticket fills its IM · Fee rows from the book walk', () => {
  it('computes them as Limit does at the walked average price', () => {
    ticket('Perpetual', ASKS);
    fireEvent.click(screen.getByText('Market'));
    qty('3');
    const market = ROWS.map((r) => text(marketLabel(r)));
    for (const v of market) expect(v).not.toBe('—');
    expect(text('Est. fee')).toBe('0.15 USDC');
    expect(cell('Initial margin (est.)')?.getAttribute('title')).toMatch(
      /at the walked average price 100\.34 \(to the tick against the order\)$/,
    );
    // Limit at 100.34 for 3: the same fee, margin and collateral after.
    limit('100.34', '3');
    for (const r of ['Est. fee', 'Initial margin', 'Collateral after'] as const) {
      expect(text(r)).toBe(market[ROWS.indexOf(r)]);
    }
  });

  it('computes them for the fillable part and keeps the "n of m" note', () => {
    ticket('Perpetual', ASKS);
    fireEvent.click(screen.getByText('Market'));
    qty('8');
    expect(text('Notional (est.)')).toMatch(/7 of 8/);
    const market = ROWS.map((r) => text(marketLabel(r)));
    for (const v of market) expect(v).not.toBe('—');
    expect(cell('Est. fee')?.getAttribute('title')).toMatch(/, for the 7 of 8 the book fills$/);
    // 2 x 100.00 + 5 x 101.00 over 7 is 100.714...: 100.72 for a buy.
    limit('100.72', '7');
    for (const r of ['Est. fee', 'Initial margin', 'Collateral after'] as const) {
      expect(text(r)).toBe(market[ROWS.indexOf(r)]);
    }
  });

  it('gives the max size with no quantity: up to what the asks hold', () => {
    ticket('Perpetual', ASKS);
    fireEvent.click(screen.getByText('Market'));
    // QA 87: with the limit that binds.
    expect(text('Max size (est.)')).toBe('7 · book depth');
    expect(cell('Max size (est.)')?.getAttribute('title')).toMatch(/The asks hold 7;/);
    expect(text('Est. fee')).toBe('—');
  });

  it('gives the max size the collateral admits, walking the book', () => {
    // 25 USDC: each lot needs 10.0x of margin, its fee and, since the venue
    // reserves a market order at its collar limit (110.00), 10.00 of loss.
    const { orders, market } = ticket('Perpetual', ASKS, '25000000');
    fireEvent.click(screen.getByText('Market'));
    const env = previewEnv(orders.account, market.store);
    const acct = previewAccount(orders.account);
    const i = market.store.instrument(PERP) as Instrument;
    const want = env && acct && marketMaxSize(env, acct, market.store.book(PERP)?.asks, i, 'buy');
    expect(want).toMatchObject({ qty: 1n, bound: 'margin' });
    expect(text('Max size (est.)')).toBe('1 · margin, 1% kept');
  });

  it('"—" only when the side is empty: a sell into no bids', () => {
    ticket('Perpetual', ASKS);
    fireEvent.click(screen.getByText('Market'));
    fireEvent.click(screen.getByText('Sell / Short'));
    qty('3');
    for (const r of ROWS) {
      expect(text(marketLabel(r))).toBe('—');
      expect(cell(marketLabel(r))?.getAttribute('title')).toBe(
        "The book's bids are empty or not live: nothing to walk",
      );
    }
  });

  it('"—" when the book is not live (the stream dropped)', () => {
    const { ms } = ticket('Perpetual', ASKS);
    fireEvent.click(screen.getByText('Market'));
    qty('3');
    expect(text('Est. fee')).not.toBe('—');
    act(() => {
      ms.drop();
    });
    for (const r of ROWS) expect(text(marketLabel(r))).toBe('—');
  });

  it('keeps the same rows in Limit and Market: nothing moves', () => {
    ticket('Perpetual', ASKS);
    limit('100', '3');
    const group = screen.getByRole('group', { name: 'pre-trade preview' });
    const rows = group.children.length;
    fireEvent.click(screen.getByText('Market'));
    expect(group.children.length).toBe(rows);
  });
});

describe('85: dated futures and options', () => {
  it('a dated future fills them in Market', () => {
    ticket('Future', ASKS);
    fireEvent.click(screen.getByText('Market'));
    qty('3');
    for (const r of ROWS) expect(text(marketLabel(r))).not.toBe('—');
    expect(text('Est. fee')).toBe('0.15 USDC');
  });

  it('an option fills them in Market, as Limit at the walked average', () => {
    // Asks 2 at 5.00 and 5 at 5.10: 3 lots average 5.0333, 5.04 for a buy.
    ticket('Option', [
      { side: 'ask', price: '500', qty: '2' },
      { side: 'ask', price: '510', qty: '5' },
    ]);
    fireEvent.click(screen.getByText('Market'));
    qty('3');
    const market = ROWS.map((r) => text(marketLabel(r)));
    for (const v of market) expect(v).not.toBe('—');
    limit('5.04', '3');
    for (const r of ['Est. fee', 'Initial margin', 'Collateral after'] as const) {
      expect(text(r)).toBe(market[ROWS.indexOf(r)]);
    }
  });

  it('marketTerms is null with no quantity or no levels', () => {
    const i = {
      tick: publishedFromWire('0.01'),
      lot: publishedFromWire('1'),
      contractSize: publishedFromWire('1'),
    } as unknown as Instrument;
    expect(marketTerms([{ price: 1n, qty: 1n }], '', i, true)).toBeNull();
    expect(marketTerms(undefined, '1', i, true)).toBeNull();
    expect(marketTerms([], '1', i, true)).toBeNull();
    expect(
      marketTerms(
        [
          { price: 3n, qty: 1n },
          { price: 4n, qty: 1n },
        ],
        '2',
        i,
        false,
      )?.price,
    ).toBe(3n);
  });
});
