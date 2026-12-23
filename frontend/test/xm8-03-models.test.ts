import { describe, expect, it } from 'vitest';
import type { OrdersClient } from '../src/client/orders';
import type { FillEvent } from '../src/store/account';
import type { Instrument, MarketStore } from '../src/store/market';
import { accountTimeline } from '../src/ui/Portfolio';
import { chainExpiry, smileRows } from '../src/ui/OptionsChain';
import { fillCash, positionDelta } from '../src/ui/Trading';
import { formatExact, publishedFromWire, type Lots, type Ticks } from '../src/units';

const p = publishedFromWire;
const DAY = 86_400_000_000_000n;
const NOW = 1_000n * DAY;

const option = (id: number, strike: string, putCall: 'Call' | 'Put', expiry = NOW + 30n * DAY) =>
  ({
    id,
    symbol: `XYZ-${strike}-${putCall[0] ?? ''}`,
    kind: 'Option',
    putCall,
    strike: p(strike),
    expiry,
    tick: p('0.5'),
    lot: p('0.01'),
    contractSize: p('1'),
  }) as unknown as Instrument;
const perp = {
  id: 1,
  symbol: 'XYZ-PERP',
  kind: 'Perpetual',
  tick: p('0.1'),
  lot: p('0.01'),
  contractSize: p('1'),
} as unknown as Instrument;

/** A market store with only what these functions read. */
function market(
  list: Instrument[],
  marks: Record<number, string>,
  extra: {
    top?: Record<number, { bid?: bigint; ask?: bigint }>;
    first?: Record<number, string>;
  } = {},
): MarketStore {
  return {
    instrument: (id: number) => list.find((i) => i.id === id),
    mark: (id: number) => (marks[id] === undefined ? null : p(marks[id])),
    forward: () => ({ value: p('1000') }),
    simulatedTime: () => NOW,
    top: (id: number) => {
      const t = extra.top?.[id];
      return t === undefined
        ? undefined
        : {
            bid: t.bid === undefined ? undefined : { price: t.bid },
            ask: t.ask === undefined ? undefined : { price: t.ask },
          };
    },
    firstMark: (id: number) =>
      extra.first?.[id] === undefined
        ? null
        : { t: NOW - DAY, value: p(extra.first[id]), forward: p('1000') },
  } as unknown as MarketStore;
}

describe('position delta', () => {
  it('a linear position: its size in the underlying', () => {
    expect(positionDelta(market([perp], {}), perp, 450n)).toBe('+4.50');
    expect(positionDelta(market([perp], {}), perp, -200n)).toBe('-2.00');
  });

  it('an option: Black-76 delta times the size; no mark, no delta', () => {
    const c = option(74, '1000', 'Call');
    const atm = positionDelta(market([c], { 74: '45.6' }), c, 1000n);
    // An ATM call's delta is just over one half: 10 contracts give about +5.
    expect(atm.startsWith('+5.')).toBe(true);
    expect(positionDelta(market([c], {}), c, 1000n)).toBe('—');
  });
});

describe('fill cash', () => {
  const fill = (side: 'buy' | 'sell'): FillEvent => ({
    acctSeq: 1n,
    t: NOW,
    orderId: 9n,
    instrument: 1,
    side,
    price: 10_005n as Ticks,
    qty: 150n as Lots,
    replayed: false,
  });
  const spot = { ...perp, kind: 'Spot' } as Instrument;
  const cash = (v: ReturnType<typeof fillCash>) => (v === null ? null : formatExact(v, 2));
  it('spot (and an option premium): a buy pays the notional, a sell receives it', () => {
    expect(cash(fillCash(fill('buy'), spot, null))).toBe('-1500.75');
    expect(cash(fillCash(fill('sell'), spot, null))).toBe('1500.75');
  });
  it('a perp moves cash by the realised PnL of the fill, unknown without the history', () => {
    expect(cash(fillCash(fill('buy'), perp, 0n))).toBe('0.00');
    // -1000 ticks x lots at tick 0.1, lot 0.01: -1.00.
    expect(cash(fillCash(fill('sell'), perp, -1000n))).toBe('-1.00');
    expect(fillCash(fill('sell'), perp, null)).toBeNull();
  });
});

describe('the account timeline', () => {
  it('newest first, typed, with the session line last', () => {
    const fills: FillEvent[] = [
      {
        acctSeq: 1n,
        t: 10n,
        orderId: 5n,
        instrument: 1,
        side: 'buy',
        price: 10_000n as Ticks,
        qty: 100n as Lots,
        replayed: true,
        liquidity: 'taker',
      },
      {
        acctSeq: 2n,
        t: 30n,
        orderId: 6n,
        instrument: 1,
        side: 'sell',
        price: 10_010n as Ticks,
        qty: 50n as Lots,
        replayed: false,
      },
    ];
    const account = {
      decimals: () => 6,
      fillList: () => fills,
      rejectionList: () => [
        { t: 20n, kind: 'order', reason: 'ZeroPrice', orderId: 0n, clOrdId: 4n },
      ],
      adlCloses: () => [],
      triggerEvents: () => [],
      settlements: () => [],
      liquidationView: () => null,
      currentSession: () => 12,
      sessionOpenedAt: () => null,
      sessionCod: () => 'on',
    };
    const orders = {
      account,
      accountId: () => 417,
      carriedFrom: () => null,
    } as unknown as OrdersClient;
    const list = accountTimeline(orders, market([perp], {}));
    expect(list.map((e) => e.kind)).toEqual(['Fill', 'Order rejected', 'Fill', 'Session']);
    expect(list[0]?.detail).toBe('SELL 0.50 XYZ-PERP @ 1,001.00');
    expect(list[1]?.detail).toBe('The price must be above 0 · ZeroPrice');
    expect(list[2]?.detail).toBe('BUY 1.00 XYZ-PERP @ 1,000.00 taker');
    expect(list[3]?.detail).toBe('session 12 · acct 417 · COD on');
    expect(accountTimeline(orders, market([perp], {}), 2)).toHaveLength(2);
  });
});

describe('the smile rows', () => {
  const c950 = option(10, '950', 'Call');
  const p950 = option(11, '950', 'Put');
  const c1050 = option(12, '1050', 'Call');
  const p1050 = option(13, '1050', 'Put');
  const rows = [
    { strike: p('950'), call: c950, put: p950 },
    { strike: p('1050'), call: c1050, put: p1050 },
  ];
  it('OTM puts below the forward, OTM calls above; band and run open from the OTM side', () => {
    const store = market(
      [c950, p950, c1050, p1050],
      { 10: '67', 11: '18', 12: '22', 13: '73' },
      {
        top: { 11: { bid: 34n, ask: 38n }, 12: { bid: 42n } },
        first: { 12: '23' },
      },
    );
    const sr = smileRows(store, rows, p('1000'), NOW);
    expect(sr.map((r) => r.side)).toEqual(['put', 'call']);
    const [lo, hi] = sr;
    expect(lo?.option?.id).toBe(11);
    expect(lo?.bidIv).not.toBeNull();
    expect(lo !== undefined && lo.bidIv !== null && lo.askIv !== null && lo.bidIv < lo.askIv).toBe(
      true,
    );
    expect(hi?.askIv).toBeNull(); // no ask quoted
    expect(hi?.openIv).not.toBeNull();
    expect(lo?.openIv).toBeNull(); // no first mark seen
    expect(lo?.callIv).not.toBeNull();
    expect(lo?.putIv).not.toBeNull();
  });

  it('without a forward or a time there are rows but no IVs', () => {
    const sr = smileRows(market([c950, p950, c1050, p1050], {}), rows, null, null);
    expect(sr).toHaveLength(2);
    expect(sr.every((r) => r.mark === null && r.bidIv === null && r.openIv === null)).toBe(true);
  });
});

describe('the chain expiry', () => {
  const a = NOW + 10n * DAY;
  const b = NOW + 30n * DAY;
  const opt = option(5, '1000', 'Call', b);
  const store = market([perp, opt], {});
  it('the picked one, else the selected option, else the first', () => {
    expect(chainExpiry(store, 1, a, [a, b])).toBe(a);
    expect(chainExpiry(store, 5, null, [a, b])).toBe(b);
    expect(chainExpiry(store, 5, NOW, [a, b])).toBe(b); // a stale pick is ignored
    expect(chainExpiry(store, 1, null, [a, b])).toBe(a);
    expect(chainExpiry(store, null, null, [])).toBeNull();
  });
});
