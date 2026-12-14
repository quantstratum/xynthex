import { describe, expect, it } from 'vitest';
import { OrdersClient } from '../src/client/orders';
import type { FillEvent } from '../src/store/account';
import { bidShare, cumulative, groupLevels, spreadOf, type BookLevel } from '../src/store/book';
import { aggregate, candleAt, CandleSeries, NS_PER_SECOND } from '../src/store/candles';
import { averagePrice, fillStats, notional, quoteOf, unrealized } from '../src/store/pnl';
import { entryClosed, runPhase } from '../src/store/run';
import { bollinger, ema, macd, rsi, sma, vwap } from '../src/ui/chart/indicators';
import { applyTheme, readTheme } from '../src/ui/theme';
import {
  exact,
  exactDiv,
  exactInt,
  formatExact,
  formatGeometry,
  midTicks,
  publishedFromWire,
  ratioOf,
  wholePercent,
  type Lots,
  type Ticks,
} from '../src/units';
import { FakeNet, FakeTimers } from './fake';

const close = (a: number | null | undefined, b: number, d = 2) => {
  expect(a).not.toBeNull();
  expect(a).toBeCloseTo(b, d);
};

describe('indicators against known vectors', () => {
  it('SMA and EMA (SMA seed)', () => {
    expect(sma([1, 2, 3, 4, 5], 3)).toEqual([null, null, 2, 3, 4]);
    // k = 2 / (3 + 1) = 0.5: 2, then 4*0.5+2*0.5 = 3, then 5*0.5+3*0.5 = 4
    expect(ema([1, 2, 3, 4, 5], 3)).toEqual([null, null, 2, 3, 4]);
    expect(ema([1, 2, 3, 6, 6], 3)).toEqual([null, null, 2, 4, 5]);
  });

  it('RSI 14 (Wilder): the StockCharts example', () => {
    const closes = [
      44.34, 44.09, 44.15, 43.61, 44.33, 44.83, 45.1, 45.42, 45.84, 46.08, 45.89, 46.03, 45.61,
      46.28, 46.28, 46.0, 46.03, 46.41, 46.22, 45.64,
    ];
    const r = rsi(closes, 14);
    expect(r.slice(0, 14).every((v) => v === null)).toBe(true);
    // First value by hand: gains 3.34 and losses 1.40 over 14 changes,
    // RSI = 100 - 100 / (1 + 3.34 / 1.40) = 70.464. The published table
    // shows 70.53 (it rounds the averages); the rest follow its smoothing.
    close(r[14], 70.4641, 3);
    const table = [66.32, 66.55, 69.41, 66.36, 57.97];
    table.forEach((v, k) => {
      expect(Math.abs((r[15 + k] ?? 0) - v)).toBeLessThan(0.15);
    });
  });

  it('Bollinger 20 with population deviation', () => {
    const v = Array.from({ length: 20 }, (_, i) => i + 1);
    const b = bollinger(v, 20, 2);
    close(b.mid[19], 10.5);
    // population sd of 1..20 = sqrt((20^2 - 1) / 12) = 5.766
    close(b.upper[19], 10.5 + 2 * 5.766, 2);
    close(b.lower[19], 10.5 - 2 * 5.766, 2);
    expect(b.mid[18]).toBeNull();
  });

  it('MACD of a straight line is constant, its histogram zero', () => {
    const v = Array.from({ length: 60 }, (_, i) => 100 + i);
    const m = macd(v, 12, 26, 9);
    expect(m.macd[24]).toBeNull();
    // EMA lag of a unit ramp is (n - 1) / 2: 13 - 6.5... fast lags 5.5, slow 12.5: MACD = 7
    close(m.macd[59], 7, 6);
    close(m.signal[59], 7, 6);
    close(m.histogram[59], 0, 6);
  });

  it('VWAP is cumulative price times volume over volume', () => {
    expect(vwap([10, 0, 60], [1, 0, 2])).toEqual([10, 10, 70 / 3]);
    expect(vwap([0], [0])).toEqual([null]);
  });
});

describe('candles from trades', () => {
  const s = (sec: number) => BigInt(sec) * NS_PER_SECOND;
  const t = (n: bigint) => n as Ticks;
  const l = (n: bigint) => n as Lots;

  it('buckets by second, keeps OHLCV, accepts a late trade', () => {
    const c = new CandleSeries();
    c.add(s(10), t(100n), l(1n));
    c.add(s(10) + 5n, t(105n), l(2n));
    c.add(s(12), t(90n), l(1n));
    c.add(s(10) + 9n, t(95n), l(1n)); // late: counts in the bar of second 10, does not move its close
    const bars = c.bars();
    expect(bars.map((b) => b.t)).toEqual([s(10), s(12)]);
    expect(bars[0]).toMatchObject({
      open: 100n,
      high: 105n,
      low: 95n,
      close: 105n,
      volume: 4n,
      trades: 3,
    });
    expect(bars[0]?.pq).toBe(100n + 210n + 95n);
  });

  it('aggregates into a timeframe on simulated time', () => {
    const c = new CandleSeries();
    for (let i = 0; i < 10; i++) c.add(s(i), t(BigInt(100 + i)), l(1n));
    const five = aggregate(c.bars(), 5);
    expect(five).toHaveLength(2);
    expect(five[0]).toMatchObject({
      t: s(0),
      open: 100n,
      high: 104n,
      low: 100n,
      close: 104n,
      volume: 5n,
    });
    expect(five[1]).toMatchObject({ t: s(5), open: 105n, close: 109n });
    expect(candleAt(five, s(7))?.t).toBe(s(5));
    expect(candleAt(five, s(-1))).toBeUndefined();
  });
});

describe('book grouping, spread and depth', () => {
  const lv = (p: bigint, q: bigint): BookLevel => ({ price: p as Ticks, qty: q as Lots });
  const bids = [lv(101n, 1n), lv(100n, 2n), lv(99n, 3n), lv(95n, 4n)];
  const asks = [lv(102n, 1n), lv(103n, 1n), lv(106n, 5n)];

  it('groups bids down and asks up by whole groups of ticks', () => {
    expect(groupLevels(bids, 'bid', 1n)).toBe(bids);
    expect(groupLevels(bids, 'bid', 5n)).toEqual([lv(100n, 3n), lv(95n, 7n)]);
    expect(groupLevels(asks, 'ask', 5n)).toEqual([lv(105n, 2n), lv(110n, 5n)]);
    expect(groupLevels(bids, 'bid', 5n, 1)).toEqual([lv(100n, 3n)]);
  });

  it('cumulates, measures the spread and the bid share', () => {
    expect(cumulative(bids).map((l) => l.qty)).toEqual([1n, 3n, 6n, 10n]);
    expect(spreadOf(bids[0], asks[0])).toEqual({ spread: 1n, midTwice: 203n });
    expect(spreadOf(undefined, asks[0])).toBeNull();
    expect(bidShare(bids, asks)).toBe(58n); // 10 of 17
    expect(bidShare([], [])).toBeNull();
  });
});

describe('run phase and order entry', () => {
  const base = { welcomed: true, definitions: 'live', sealed: false, ended: false } as const;
  it('follows welcome, runStatus and runEnded', () => {
    expect(runPhase({ ...base, welcomed: false })).toBe('starting');
    expect(runPhase({ ...base, definitions: 'syncing' })).toBe('starting');
    expect(runPhase(base)).toBe('live');
    expect(runPhase({ ...base, sealed: true })).toBe('sealing');
    expect(runPhase({ ...base, ended: true })).toBe('sealing');
  });
  it('closes entry when sealing, starting or the instrument is not active', () => {
    expect(entryClosed('live', 'Active')).toBeNull();
    expect(entryClosed('sealing', 'Active')).toMatch(/^Market closed/);
    expect(entryClosed('starting', undefined)).toMatch(/not open yet/);
    expect(entryClosed('live', 'Halted')).toMatch(/halted/);
  });
});

describe('average price and PnL from fills', () => {
  const i = {
    tick: publishedFromWire('0.5'),
    lot: publishedFromWire('0.01'),
    contractSize: publishedFromWire('1'),
  };
  let seq = 0n;
  const fill = (side: 'buy' | 'sell', price: bigint, qty: bigint): FillEvent => ({
    acctSeq: (seq += 1n),
    t: 0n,
    orderId: 1n,
    instrument: 42,
    side,
    price: price as Ticks,
    qty: qty as Lots,
    replayed: false,
  });

  it('averages adds, realises a partial close, reopens across zero', () => {
    // buy 1.00 at 1000, buy 1.00 at 1010: avg 1005
    let s = fillStats([fill('buy', 2000n, 100n), fill('buy', 2020n, 100n)]);
    expect(s.lots).toBe(200n);
    expect(formatExact(averagePrice(s, i, 2) ?? exactInt(0n))).toBe('1005.00');
    // mark 1020: uPnL = (1020 - 1005) * 2 = 30
    expect(formatExact(unrealized(s, publishedFromWire('1020'), i), 2)).toBe('30.00');
    // sell 1.00 at 1015: realised (1015 - 1005) * 1 = 10
    s = fillStats([fill('buy', 2000n, 100n), fill('buy', 2020n, 100n), fill('sell', 2030n, 100n)]);
    expect(formatExact(quoteOf(s.realized, i), 2)).toBe('10.00');
    expect(s.lots).toBe(100n);
    // sell 3.00 at 1000 from long 2: realised -10, then short 1 at 1000
    s = fillStats([fill('buy', 2000n, 100n), fill('buy', 2020n, 100n), fill('sell', 2000n, 300n)]);
    expect(s.lots).toBe(-100n);
    expect(formatExact(quoteOf(s.realized, i), 2)).toBe('-10.00');
    expect(formatExact(averagePrice(s, i, 2) ?? exactInt(0n))).toBe('1000.00');
  });

  it('skips unknown sides and gives the notional', () => {
    const s = fillStats([{ ...fill('buy', 1n, 1n), side: { unknown: 'x' } }]);
    expect(s.skipped).toBe(1);
    expect(averagePrice(s, i, 2)).toBeNull();
    expect(formatExact(notional(3001n, 10n, i), 3)).toBe('150.050');
  });
});

describe('exact decimals for display', () => {
  it('divides with rounding half away from zero', () => {
    expect(formatExact(exactDiv(exactInt(1n), exactInt(3n), 4) ?? exactInt(0n))).toBe('0.3333');
    expect(formatExact(exactDiv(exactInt(-5n), exactInt(2n), 0) ?? exactInt(0n))).toBe('-3');
    expect(exactDiv(exactInt(1n), exactInt(0n), 2)).toBeNull();
    expect(formatExact(exact(publishedFromWire('1.50')), 3)).toBe('1.500');
  });
  it('ratios, percent, mid and geometry readouts', () => {
    expect(formatExact(ratioOf(1n, 4n, 100n, 1) ?? exactInt(0n))).toBe('25.0');
    expect(ratioOf(1n, 0n, 100n, 1)).toBeNull();
    expect(wholePercent(2n, 3n)).toBe(66n);
    expect(midTicks(100n as Ticks, 103n as Ticks, false)).toBe(101n);
    expect(midTicks(100n as Ticks, 103n as Ticks, true)).toBe(102n);
    expect(formatGeometry(12.345, 2)).toBe('12.35');
    expect(formatGeometry(null, 2)).toBe('—');
  });
});

describe('theme', () => {
  it('reads, applies and persists the theme', () => {
    const store = new Map<string, string>();
    const storage = {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => {
        store.set(k, v);
      },
    };
    expect(readTheme(storage)).toBe('dark');
    const root = { dataset: {} as Record<string, string> };
    applyTheme('cvd', root as unknown as HTMLElement, storage);
    expect(root.dataset['theme']).toBe('cvd');
    expect(readTheme(storage)).toBe('cvd');
    store.set('xynthex.theme', 'neon');
    expect(readTheme(storage)).toBe('dark');
  });
});

describe('modify sends replaceOrder', () => {
  it('one pending replace per order, only with an open session', () => {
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
    expect(orders.replace(5001n, 3001n as Ticks, 10n as Lots)).toBeNull();
    orders.openSession('off');
    s.emit({
      type: 'sessionInfo',
      session: 3,
      account: 7,
      cod: 'off',
      cashDecimals: 6,
      xyzQuantum: '0.001',
    });
    const r = orders.replace(5001n, 3001n as Ticks, 10n as Lots);
    expect(r).not.toBeNull();
    expect(s.sent.at(-1)).toMatchObject({
      type: 'replaceOrder',
      by: 'orderId',
      orderId: '5001',
      price: '3001',
      qty: '10',
    });
    expect(orders.replace(5001n, 3002n as Ticks, 10n as Lots)).toBeNull();
    expect(orders.pendingRequest('replaceOrder', 5001n)).toBeDefined();
  });
});
