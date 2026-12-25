// @vitest-environment jsdom
// QA batch 7 (live v1.0.1): the TP/SL popover keeps its fields still, caps
// its quantity at the position and shows the mark at the price's decimals
// (47); the chart's position label is in the legend, not on the canvas
// (48); the last price's pill is the newest bar's close and a scroll to
// real time button shows when it is out of view (49); no disabled drawing
// tools (50); Fills and Order history show the time only (51).
import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import type { Candle } from '../src/store/candles';
import type { Instrument, MarketStore } from '../src/store/market';
import {
  exact,
  formatExact,
  formatSimClock,
  formatSimTime,
  publishedFromWire,
  type Lots,
  type Ticks,
} from '../src/units';
import { CandleChart, lastBarOutOfView, stackTags } from '../src/ui/chart/CandleChart';
import { Fills, OrderHistory, simTimeTitle } from '../src/ui/Trading';
import {
  capText,
  legEstimate,
  legsAcross,
  TpSl,
  tpSlPlace,
  tpSlQtyProblem,
  tpSlTickets,
} from '../src/ui/TpSl';
import { showValue } from '../src/ui/triggerCross';
import { protectionText, triggerShort } from '../src/ui/triggerText';
import { definition, FakeNet, FakeTimers } from './fake';

// What the chart was told: series options, price lines and their
// updates, and the time scale's range and scroll.
const seen = vi.hoisted(() => ({
  series: [] as { kind: unknown; options: Record<string, unknown>[] }[],
  lines: [] as { kind: unknown; options: Record<string, unknown>[] }[],
  onRange: [] as (() => void)[],
  range: null as { from: number; to: number } | null,
  realtime: 0,
  scrolledTo: null as [number, boolean] | null,
}));

vi.mock('lightweight-charts', () => {
  const stub = (): unknown =>
    new Proxy(function () {}, {
      get: (_t, k) =>
        k === 'then' || k === Symbol.iterator
          ? undefined
          : k === Symbol.toPrimitive
            ? () => 0
            : k === 'length'
              ? 0
              : stub(),
      apply: () => stub(),
    });
  const series = (kind: unknown, options: Record<string, unknown>) => {
    const s = { kind, options: [options] };
    seen.series.push(s);
    return new Proxy(
      {},
      {
        get: (_t, k) =>
          k === 'applyOptions'
            ? (o: Record<string, unknown>) => {
                s.options.push(o);
              }
            : k === 'createPriceLine'
              ? (o: Record<string, unknown>) => {
                  const l = { kind, options: [o] };
                  seen.lines.push(l);
                  return {
                    applyOptions: (p: Record<string, unknown>) => {
                      l.options.push(p);
                    },
                  };
                }
              : k === 'priceToCoordinate'
                ? () => null
                : k === 'then'
                  ? undefined
                  : stub(),
      },
    );
  };
  const pane = { getHeight: () => 300, getSeries: () => [1], setStretchFactor: () => undefined };
  const timeScale = {
    subscribeVisibleLogicalRangeChange: (f: () => void) => {
      seen.onRange.push(f);
    },
    getVisibleLogicalRange: () => seen.range,
    // Not laid out: no fit of the bars to the width (QA N22).
    subscribeSizeChange: () => undefined,
    width: () => 0,
    options: () => ({ rightOffset: 6.5 }),
    scrollToPosition: (at: number, animated: boolean) => {
      seen.realtime += 1;
      seen.scrolledTo = [at, animated];
    },
  };
  return {
    CandlestickSeries: 'candles',
    HistogramSeries: 'histogram',
    LineSeries: 'line',
    CrosshairMode: { Normal: 0 },
    LineStyle: { Dashed: 2, Dotted: 1, Solid: 0 },
    createSeriesMarkers: () => stub(),
    createChart: () =>
      new Proxy(
        {},
        {
          get: (_t, k) =>
            k === 'addSeries'
              ? series
              : k === 'panes'
                ? () => [pane]
                : k === 'timeScale'
                  ? () => timeScale
                  : k === 'priceScale'
                    ? () => ({ width: () => 60 })
                    : k === 'then'
                      ? undefined
                      : stub(),
        },
      ),
  };
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  localStorage.clear();
});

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
const sessionInfo = {
  type: 'sessionInfo',
  session: 3,
  account: 7,
  cod: 'off',
  cashDecimals: 6,
  xyzQuantum: '0.001',
};

/** An order report's common fields. */
const report = (type: string, acctSeq: number, extra: object) => ({
  type,
  acctSeq: String(acctSeq),
  seq: String(acctSeq),
  index: 0,
  t: String(acctSeq * 1000),
  session: 3,
  replayed: false,
  orderId: '9',
  clOrdId: '1',
  instrument: 42,
  side: 'buy',
  cumQty: '0',
  cumCash: '0',
  leaves: '2',
  status: 'new',
  ...extra,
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
  s.emit(welcome);
  orders.openSession('off');
  s.emit(sessionInfo);
  return { orders, s };
}

const sent = (s: { sent: unknown[] }, type: string) =>
  (s.sent as { type: string }[]).filter((m) => m.type === type);

/** The QA's perpetual: a 0.01 tick and whole lots, a position of LONG 2. */
const perp = {
  id: 42,
  symbol: 'XYZ-PERP',
  kind: 'Perpetual',
  tick: publishedFromWire('0.01'),
  lot: publishedFromWire('1'),
  contractSize: publishedFromWire('1'),
  minQty: 1n,
  maxQty: 20_000n,
  expiry: 0n,
  strike: publishedFromWire('0'),
  putCall: 'None',
  status: 'Active',
} as unknown as Instrument;

/** The QA's mark: 999.849254, as published. */
const market = {
  instrument: () => perp,
  subscribe: () => () => undefined,
  version: () => 0,
  connectionState: () => 'open',
  trades: () => [],
  mark: () => publishedFromWire('999.849254'),
  indexValue: () => null,
} as unknown as MarketStore;

describe('QA 47: the TP/SL popover', () => {
  it('above its button, its top is pinned once measured: the fields never move', () => {
    const win = { innerWidth: 1440, innerHeight: 768 };
    const r = { top: 700, bottom: 720, right: 900 };
    // First laid out from its bottom edge (height unknown).
    expect(tpSlPlace(r, win)).toMatchObject({ top: 'auto', bottom: 72 });
    // Measured 300 px tall: its top is where that put it, its bottom free.
    expect(tpSlPlace(r, win, 300)).toMatchObject({ top: 396, bottom: 'auto', maxHeight: 364 });
    // Below its button nothing changes.
    expect(tpSlPlace({ top: 100, bottom: 120, right: 900 }, win, 300)).toMatchObject({
      top: 124,
      bottom: 'auto',
    });
    // Taller than the room under it: up, to end inside the window.
    expect(tpSlPlace({ top: 400, bottom: 420, right: 300 }, win, 500, 420)).toMatchObject({
      top: win.innerHeight - 508,
      maxHeight: 500,
    });
  });

  it('the warning appears under the fields; the dialog keeps its top', () => {
    const { orders } = session();
    vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockReturnValue(300);
    render(<TpSl orders={orders} market={market} instrument={perp} lots={2n} />);
    const opener = screen.getByRole('button', { name: 'TP/SL XYZ-PERP position' });
    opener.getBoundingClientRect = () =>
      ({ top: 700, bottom: 720, left: 860, right: 900, width: 40, height: 20 }) as DOMRect;
    fireEvent.click(opener);
    const dialog = screen.getByRole('dialog', { name: 'TP/SL XYZ-PERP position' });
    expect(dialog.style.top).toBe('396px');
    expect(dialog.style.bottom).toBe('auto');
    fireEvent.change(screen.getByLabelText('take profit price'), { target: { value: '990' } });
    expect(screen.getByRole('alert').textContent).toContain('Take profit 990.00: mark 999.85 now');
    expect(dialog.style.top).toBe('396px');
    expect(dialog.style.bottom).toBe('auto');
    // Scrolled, it follows its button with the same height.
    act(() => {
      window.dispatchEvent(new Event('scroll'));
    });
    expect(dialog.style.top).toBe('396px');
  });

  it('a quantity over the position is invalid, said under the field, and "at most" is the position', () => {
    const { orders, s } = session();
    render(<TpSl orders={orders} market={market} instrument={perp} lots={2n} />);
    fireEvent.click(screen.getByRole('button', { name: 'TP/SL XYZ-PERP position' }));
    const qty = screen.getByLabelText('TP/SL quantity');
    expect(qty.getAttribute('aria-invalid')).toBe('false');
    expect(screen.getByText(/at fire time, at most 2\./)).toBeTruthy();
    fireEvent.change(qty, { target: { value: '10052' } });
    expect(qty.getAttribute('aria-invalid')).toBe('true');
    const problem = document.getElementById(qty.getAttribute('aria-describedby') ?? '');
    expect(problem?.textContent).toBe('Quantity must be at most the position (2)');
    expect(screen.getByText(/at fire time, at most 2\./)).toBeTruthy();
    expect(screen.queryByText(/10,052/)).toBeNull();
    fireEvent.change(screen.getByLabelText('stop loss price'), { target: { value: '900' } });
    fireEvent.click(screen.getByRole('button', { name: 'Place TP/SL' }));
    expect(sent(s, 'placeTrigger')).toEqual([]);
  });

  it('the quantity rules: the position caps it, the lot and the limits still apply', () => {
    expect(tpSlQtyProblem(perp, 2n, '3')).toBe('Quantity must be at most the position (2)');
    expect(tpSlQtyProblem(perp, -2n, '3')).toBe('Quantity must be at most the position (2)');
    expect(tpSlQtyProblem(perp, 2n, '2')).toBeNull();
    expect(tpSlQtyProblem(perp, 2n, '1')).toBeNull();
    expect(tpSlQtyProblem(perp, 2n, '1.5')).toBe('Quantity must be a multiple of the lot 1');
    expect(tpSlQtyProblem(perp, 2n, ' ')).toBe('Enter a quantity');
    expect(tpSlTickets(perp, 2n, '1100', '', 'mark', '10052')).toBe(
      'Quantity must be at most the position (2)',
    );
    expect(capText(perp, 2n, '10052')).toBe('2');
    expect(capText(perp, -2n, '1')).toBe('1');
    expect(capText(perp, 2n, 'x')).toBe('the quantity');
  });

  it("the mark at the price's decimals, finer only to tell it from the level", () => {
    const v = exact(publishedFromWire('999.849254'));
    expect(showValue(v, perp)).toBe('999.85');
    expect(showValue(v, perp, 99_000n as Ticks)).toBe('999.85');
    // 999.85 would read as on the level: the exact value is under it.
    expect(showValue(v, perp, 99_985n as Ticks)).toBe('999.849');
    expect(showValue(exact(publishedFromWire('1001')), perp, 99_000n as Ticks)).toBe('1,001.00');
    const legs = tpSlTickets(perp, 2n, '990', '', 'mark');
    if (typeof legs === 'string') throw new Error(legs);
    expect(legsAcross(market, perp, legs)).toEqual(['Take profit 990.00: mark 999.85 now']);
  });
});

/** Bars a minute apart (each its own 15 s bar), the newest closing at 1,002.00. */
function bars(n: number): Candle[] {
  return Array.from({ length: n }, (_, k) => {
    const close = (k === n - 1 ? 100_100n : 100_000n + BigInt(k)) as Ticks;
    return {
      t: BigInt(k + 1) * 60_000_000_000n,
      open: 100_000n as Ticks,
      high: 100_200n as Ticks,
      low: 99_900n as Ticks,
      close,
      volume: 1n as Lots,
      pq: 0n,
      trades: 1,
    };
  });
}

/** The chart's store: `perp` in lots of 0.01, a mark of 1,001. */
const chartPerp = { ...perp, lot: publishedFromWire('0.01') };
function chartStore(n: number): MarketStore {
  const candles = bars(n);
  return {
    instrument: (id: number) => (id === 42 ? chartPerp : undefined),
    candleSeries: () => undefined,
    candles: () => candles,
    wantCandleHistory: () => undefined,
    loadCandleHistory: () => Promise.resolve(),
    mark: () => publishedFromWire('1001'),
    subscribe: () => () => undefined,
    version: () => 0,
  } as unknown as MarketStore;
}

/** An orders client holding LONG 2.00 (lots of 0.01) bought at 1,000.00. */
function long2() {
  const { orders, s } = session();
  s.emit({
    type: 'accountSnapshot',
    id: 1,
    seq: '0',
    t: '1',
    orders: [],
    positions: [{ instrument: 42, lots: '200' }],
    collateral: null,
    liquidation: null,
  });
  s.emit(report('fill', 1, { tradeId: '1', liquidity: 'taker', price: '100000', qty: '200' }));
  // Recovery done: the fills add up to the position.
  s.emit({ type: 'replayComplete', through: '1', latest: '1' });
  return orders;
}

describe('QA 48 to 50: the candle chart', () => {
  beforeEach(() => {
    seen.series.length = 0;
    seen.lines.length = 0;
    seen.onRange.length = 0;
    seen.range = null;
    seen.realtime = 0;
    vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(
      {} as unknown as CanvasRenderingContext2D,
    );
  });

  it('48: the position label is in the legend; its line draws no title on the canvas', () => {
    render(<CandleChart store={chartStore(5)} orders={long2()} id={42} />);
    const legend = screen.getByTestId('chart-position');
    expect(legend.textContent).toBe('LONG 2.00 · avg 1,000.00 · uPnL +2.00');
    expect(screen.getByRole('group', { name: 'chart readout' }).contains(legend)).toBe(true);
    const position = seen.lines.filter((l) => l.options[0]?.['lineStyle'] === 1);
    expect(position).toHaveLength(1);
    expect(position[0]?.options[0]).toMatchObject({
      price: 1000,
      title: '',
      axisLabelVisible: true,
    });
    // No price line draws a title on the canvas.
    expect(seen.lines.every((l) => (l.options[0]?.['title'] ?? '') === '')).toBe(true);
  });

  it('48: no position, no legend line', () => {
    const { orders } = session();
    render(<CandleChart store={chartStore(5)} orders={orders} id={42} />);
    expect(screen.queryByTestId('chart-position')).toBeNull();
  });

  it('48: order tags are stacked, never overlapping, inside the pane', () => {
    // Two orders beyond the top edge, at the same spot: the second goes under the first.
    expect(stackTags([12, 12], 300)).toEqual([12, 32]);
    // Kept in order, each 20 px apart, the input order kept.
    expect(stackTags([100, 95, 300], 300)).toEqual([115, 95, 288]);
    // At the bottom edge they push back up.
    expect(stackTags([288, 288, 288], 300)).toEqual([248, 268, 288]);
    expect(stackTags([50, 200], 300)).toEqual([50, 200]);
  });

  it("49: the series' own pill is off; the last price's pill is the newest close", () => {
    render(<CandleChart store={chartStore(5)} orders={long2()} id={42} />);
    const candles = seen.series.find((s) => s.kind === 'candles');
    const close = seen.series.find((s) => s.kind === 'line' && s.options[0]?.['lineWidth'] === 2);
    expect(candles?.options[0]?.['lastValueVisible']).toBe(false);
    expect(close?.options[0]?.['lastValueVisible']).toBe(false);
    const pills = seen.lines.filter((l) => l.options[0]?.['lineVisible'] === false);
    expect(pills.map((p) => p.kind)).toEqual(['candles', 'line']);
    for (const p of pills) {
      expect(Object.assign({}, ...p.options)).toMatchObject({
        price: 1001,
        axisLabelVisible: true,
      });
    }
  });

  it('49: scrolled back, a scroll to real time button; it scrolls and goes', () => {
    render(<CandleChart store={chartStore(50)} orders={long2()} id={42} />);
    const fire = () => {
      act(() => {
        for (const f of seen.onRange) f();
      });
    };
    seen.range = { from: 30, to: 52 };
    fire();
    expect(screen.queryByRole('button', { name: 'Scroll to real time' })).toBeNull();
    seen.range = { from: 0, to: 20 };
    fire();
    const button = screen.getByRole('button', { name: 'Scroll to real time' });
    expect(button.style.right).toBe('68px');
    fireEvent.click(button);
    expect(seen.realtime).toBe(1);
    // To the chart's own right offset, at once.
    expect(seen.scrolledTo).toEqual([6.5, false]);
    seen.range = { from: 30, to: 52 };
    fire();
    expect(screen.queryByRole('button', { name: 'Scroll to real time' })).toBeNull();
  });

  it('49: out of view is the newest bar past the visible range', () => {
    expect(lastBarOutOfView(null, 10)).toBe(false);
    expect(lastBarOutOfView({ from: 0, to: 5 }, 0)).toBe(false);
    expect(lastBarOutOfView({ from: 0, to: 8.9 }, 10)).toBe(true);
    expect(lastBarOutOfView({ from: 0, to: 9 }, 10)).toBe(false);
    expect(lastBarOutOfView({ from: 0, to: 15 }, 10)).toBe(false);
  });

  it('50: no drawing tools column: no disabled tool buttons', () => {
    render(<CandleChart store={chartStore(5)} orders={long2()} id={42} />);
    expect(screen.queryByRole('toolbar', { name: /drawing tools/ })).toBeNull();
    for (const name of [
      'Crosshair',
      'Trend line',
      'Horizontal line',
      'Rectangle',
      'Fibonacci',
      'Measure',
      'Text',
      'Magnet',
      'Hide drawings',
      'Remove drawings',
    ]) {
      expect(screen.queryByRole('button', { name })).toBeNull();
    }
    expect(document.body.textContent).not.toMatch(/not available yet/);
    const css = readFileSync(join(__dirname, '../src/ui/chart/CandleChart.module.css'), 'utf8');
    expect(css).not.toMatch(/\.tools? \{/);
  });
});

describe('QA 51: Fills and Order history show the time only', () => {
  // 2027-01-04 10:32:12.345 UTC, in ns.
  const at = 1_799_058_732_345_000_000n;

  function trading() {
    const net = new FakeNet();
    const timers = new FakeTimers();
    const options = { url: 'u', token: 't', socket: net.factory, timers };
    const m = new MarketClient(options);
    const orders = new OrdersClient(options);
    m.start();
    const ms = net.last();
    orders.start();
    const os = net.last();
    ms.open();
    ms.emit(welcome);
    ms.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
    os.open();
    os.emit(welcome);
    orders.openSession('off');
    os.emit(sessionInfo);
    return { store: m.store, orders, os };
  }

  it('HH:MM:SS.mmm in both tables, the full date and time in the title', () => {
    expect(formatSimTime(at)).toBe('2027-01-04 10:32:12.345');
    const { store, orders, os } = trading();
    const reqId = orders.newOrder({
      instrument: 42,
      side: 'buy',
      ordType: 'limit',
      price: 2000n as Ticks,
      qty: 100n as never,
      tif: 'gtc',
    });
    act(() => {
      os.emit(
        report('orderAccepted', 1, {
          limit: '2000',
          reqRef: reqId,
          reqSession: 3,
          orderId: '40',
          clOrdId: '1',
          t: String(at),
        }),
      );
      os.emit(
        report('fill', 2, {
          orderId: '40',
          clOrdId: '1',
          tradeId: '7',
          liquidity: 'taker',
          price: '2000',
          qty: '100',
          cumQty: '100',
          leaves: '0',
          status: 'filled',
          t: String(at),
        }),
      );
      os.emit(
        report('orderDone', 3, {
          orderId: '40',
          clOrdId: '1',
          terminal: 'filled',
          cancelReason: null,
          status: 'filled',
          cumQty: '100',
          leaves: '0',
          t: String(at),
        }),
      );
    });
    const time = (label: string) => {
      const cell = screen.getByLabelText(label).querySelector('tbody tr td');
      return { text: cell?.textContent, title: cell?.getAttribute('title') };
    };
    const { unmount } = render(<Fills orders={orders} market={store} />);
    expect(time('fills')).toEqual({ text: '10:32:12.345', title: '2027-01-04 10:32:12.345 UTC' });
    unmount();
    render(<Fills orders={orders} market={store} wide />);
    expect(time('fills')).toEqual({ text: '10:32:12.345', title: '2027-01-04 10:32:12.345 UTC' });
    cleanup();
    render(<OrderHistory orders={orders} market={store} />);
    const h = time('order history');
    expect(h.text).toBe(formatSimClock(at));
    expect(h.title?.startsWith(simTimeTitle(at))).toBe(true);
  });
});

describe('QA 53: the smile metrics fit a 1440 x 757 screen', () => {
  const css = readFileSync(join(__dirname, '../src/ui/OptionsChain.module.css'), 'utf8');
  const rule = (selector: string) =>
    new RegExp(`${selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')} \\{([^}]*)\\}`).exec(css)?.[1] ??
    '';

  it('each metric is one row, label left and value right, the value never wrapped', () => {
    // Measured live at 1440 x 757: the four rows end at 697 px, inside the
    // panel's 724 px; stacked (label over value) the last ended at 735.
    expect(rule('.smileStats > div:not(:last-child)')).toMatch(/display: flex;/);
    expect(rule('.smileStats > div:not(:last-child)')).toMatch(/justify-content: space-between;/);
    expect(rule('.smileStats > div:not(:last-child) > dd')).toMatch(/white-space: nowrap;/);
    // The note under them scrolls with the panel, never pushed past it unseen.
    expect(css).toMatch(/\.smileStats \{\s*min-height: 0;\s*overflow-y: auto;/);
  });
});

// A TP/SL just placed closed its dialog and nothing else on the page
// changed: no line on the chart, no count, no word in the row.
describe('a placed TP/SL is in view', () => {
  beforeEach(() => {
    vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(
      {} as unknown as CanvasRenderingContext2D,
    );
  });

  const leg = (triggerId: string, op: string, level: string) => ({
    type: 'openTrigger',
    seq: '20',
    t: '20000',
    status: 'open',
    triggerId,
    clOrdId: triggerId,
    session: 3,
    instrument: 42,
    side: 'sell',
    qty: '1',
    source: 'mark',
    op,
    level,
    ordType: 'market',
    price: '0',
    tif: '',
    reduceOnly: true,
    oco: '1',
  });

  it('the chart draws a line at each level, and takes it away with its trigger', () => {
    const { orders, s } = session();
    s.emit(leg('1', 'atOrAbove', '101000'));
    s.emit(leg('2', 'atOrBelow', '99000'));
    const from = seen.lines.length;
    render(<CandleChart store={chartStore(5)} orders={orders} id={42} />);
    const prices = () => seen.lines.slice(from).map((l) => l.options[0]?.['price']);
    expect(prices()).toContain(1010);
    expect(prices()).toContain(990);
    const again = seen.lines.length;
    act(() => {
      s.emit({ ...leg('2', 'atOrBelow', '99000'), seq: '21', status: 'cancelled' });
    });
    const after = seen.lines.slice(again).map((l) => l.options[0]?.['price']);
    expect(after).toContain(1010);
    expect(after).not.toContain(990);
  });

  const open = (extra: object[] = []) => {
    const { orders, s } = session();
    s.emit(leg('1', 'atOrAbove', '101000'));
    s.emit(leg('2', 'atOrBelow', '99000'));
    for (const x of extra) s.emit(x);
    render(
      <TpSl
        orders={orders}
        market={market}
        instrument={perp}
        lots={1n}
        entry={exact(publishedFromWire('1000'))}
      />,
    );
    const button = screen.getByRole('button', { name: /TP\/SL XYZ-PERP position$/ });
    fireEvent.click(button);
    return { orders, s, button };
  };
  const field = (name: string) => screen.getByLabelText<HTMLInputElement>(name);
  const saveButton = () => screen.getByRole<HTMLButtonElement>('button', { name: 'Save changes' });
  const answer = (m: object, n: number, extra: object) => {
    const p = m as { reqId: string; clOrdId: string };
    return {
      acctSeq: String(n),
      seq: String(30 + n),
      index: 0,
      t: '30000',
      replayed: false,
      reqRef: p.reqId,
      reqSession: 3,
      session: 3,
      clOrdId: p.clOrdId,
      ...extra,
    };
  };

  it('the button has the levels; the dialog opens on them, in the first price', () => {
    const { button, s } = open();
    expect(button.textContent).toBe('1,010.00 / 990.00, TP/SL XYZ-PERP position');
    expect(field('take profit price').value).toBe('1,010.00');
    expect(field('stop loss price').value).toBe('990.00');
    expect(document.activeElement).toBe(field('take profit price'));
    expect(saveButton().disabled).toBe(true);
    fireEvent.click(screen.getByRole('button', { name: 'Cancel SL, XYZ-PERP at 990.00' }));
    expect(sent(s, 'cancelTrigger')).toHaveLength(1);
  });

  it('a new price places the pair again and cancels the old once both are accepted', () => {
    const { s } = open();
    fireEvent.change(field('stop loss price'), { target: { value: '995' } });
    fireEvent.click(saveButton());
    expect(screen.queryByRole('dialog')).toBeNull();
    const placed = sent(s, 'placeTrigger') as unknown as Record<string, unknown>[];
    expect(placed.map((m) => [m['op'], m['level'], m['reduceOnly']])).toEqual([
      ['atOrAbove', '101000', true],
      ['atOrBelow', '99500', true],
    ]);
    expect(placed[0]?.['oco']).toBe(placed[1]?.['oco']);
    const accept = (k: number) => {
      const row = leg(
        String(10 + k),
        k === 0 ? 'atOrAbove' : 'atOrBelow',
        k === 0 ? '101000' : '99500',
      );
      act(() => {
        s.emit({ ...row, ...answer(placed[k] ?? {}, k + 1, {}), type: 'triggerAccepted' });
      });
    };
    accept(0);
    // One is not enough: the position keeps its old stop.
    expect(sent(s, 'cancelTrigger')).toEqual([]);
    accept(1);
    expect(
      sent(s, 'cancelTrigger').map((m) => (m as unknown as { clOrdId: string }).clOrdId),
    ).toEqual(['1', '2']);
  });

  it('refused, the old levels stay and the row says so', () => {
    const { s } = open();
    fireEvent.change(field('stop loss price'), { target: { value: '995' } });
    fireEvent.click(saveButton());
    const placed = sent(s, 'placeTrigger') as unknown as Record<string, unknown>[];
    act(() => {
      s.emit({ type: 'triggerRejected', reason: 'invalid', ...answer(placed[1] ?? {}, 1, {}) });
    });
    const cancelled = sent(s, 'cancelTrigger').map(
      (m) => (m as unknown as { clOrdId: string }).clOrdId,
    );
    // Only the other new one, never the old pair.
    expect(cancelled).toEqual([placed[0]?.['clOrdId']]);
    expect(screen.getByText(/^TP\/SL not changed: .*The earlier levels stay$/)).toBeTruthy();
  });

  it('with no levels the button says TP/SL, and is a key like Close (QA N98)', () => {
    const { orders } = session();
    render(<TpSl orders={orders} market={market} instrument={perp} lots={1n} />);
    const button = screen.getByRole('button', { name: 'TP/SL XYZ-PERP position' });
    expect(button.textContent).toBe('TP/SL');
    expect(button.className).toMatch(/secondaryButton/);
  });

  it('Keep on "Save anyway" gives the focus back to Save (QA N101)', () => {
    open();
    fireEvent.change(field('take profit price'), { target: { value: '900' } });
    fireEvent.click(saveButton());
    const keep = screen.queryByRole('button', { name: 'Keep' });
    if (keep === null) throw new Error('no confirm');
    fireEvent.click(keep);
    expect(document.activeElement).toBe(saveButton());
  });

  it('the button is named by its levels first (QA N102)', () => {
    const { button } = open();
    // From its content: on a phone the slash is not seen, and a label with it was another name.
    expect(button.hasAttribute('aria-label')).toBe(false);
    expect(
      screen.getByRole('button', { name: /^1,010\.00.*990\.00.*TP\/SL XYZ-PERP position$/ }),
    ).toBe(button);
  });

  it('the quantity follows the position until it is typed in (QA N100)', () => {
    const { orders } = session();
    const at = (lots: bigint) => (
      <TpSl orders={orders} market={market} instrument={perp} lots={lots} />
    );
    const { rerender } = render(at(5n));
    fireEvent.click(screen.getByRole('button', { name: 'TP/SL XYZ-PERP position' }));
    expect(field('TP/SL quantity').value).toBe('5');
    rerender(at(3n));
    expect(field('TP/SL quantity').value).toBe('3');
    fireEvent.change(field('TP/SL quantity'), { target: { value: '2' } });
    rerender(at(4n));
    expect(field('TP/SL quantity').value).toBe('2');
  });

  it('a level that fires while it is open is said (QA N100)', () => {
    const { s } = open();
    act(() => {
      s.emit({
        type: 'triggerFired',
        acctSeq: '40',
        seq: '40',
        index: 0,
        t: '40000',
        replayed: false,
        session: 3,
        triggerId: '1',
        clOrdId: '1',
        instrument: 42,
        side: 'sell',
        qty: '1',
        orderId: '77',
        childClOrdId: '78',
      });
    });
    expect(
      within(screen.getByRole('dialog')).getByText(/^TP 1,010\.00 fired while this was open/),
    ).toBeTruthy();
  });

  it('several of a kind are listed over the form of a new one', () => {
    const { button } = open([leg('3', 'atOrBelow', '98000')]);
    // The stop the price meets first, and how many more.
    expect(button.textContent).toMatch(/^1,010\.00 \/ 990\.00 \+1,/);
    const list = screen.getByRole('group', { name: 'open TP/SL' });
    expect([...list.querySelectorAll('li > span')].map((x) => x.textContent)).toEqual([
      'TP 1,010.00 × 1',
      'SL 990.00 × 1',
      'SL 980.00 × 1',
    ]);
    expect(screen.getByRole('button', { name: 'Place TP/SL' })).toBeTruthy();
  });

  it('the estimate closes at most the position, and a short gains as it falls', () => {
    const at = (lots: bigint, qty: bigint, level: bigint) =>
      formatExact(
        legEstimate(perp, lots, qty, level as Ticks, exact(publishedFromWire('1000'))),
        2,
      );
    expect(at(2n, 5n, 101_000n)).toBe('20.00');
    expect(at(-2n, 1n, 99_000n)).toBe('10.00');
    expect(at(2n, 2n, 99_000n)).toBe('-20.00');
  });

  it("the row's words: the take profits first, only what closes that position", () => {
    const { orders, s } = session();
    s.emit(leg('2', 'atOrBelow', '99000'));
    s.emit(leg('3', 'atOrAbove', '101000'));
    s.emit({ ...leg('4', 'atOrBelow', '98000'), reduceOnly: false });
    const open = orders.account.openTriggers();
    expect(protectionText(perp, 1n, open)).toBe('TP 1,010.00 · SL 990.00');
    expect(protectionText(perp, -1n, open)).toBeNull();
    expect(protectionText(perp, 0n, open)).toBeNull();
    expect(open.map(triggerShort)).toEqual(['SL', 'TP', 'STP']);
  });
});
