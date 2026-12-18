// @vitest-environment jsdom
// The candle chart takes the theme's colours when it is first mounted, not
// only on a theme change: the palette is applied once the chart exists.
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { CandleSeries, FRAME_AUTO, FRAME_KEPT } from '../src/store/candles';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { OrdersClient } from '../src/client/orders';
import type { Instrument, MarketStore } from '../src/store/market';
import { publishedFromWire, type Lots, type Ticks } from '../src/units';
import {
  CandleChart,
  PRINT_CHART_H,
  PRINT_CHART_W,
  SHOT_INTERVAL_MS,
  TIME_LABEL_ROOM_PX,
  printScale,
} from '../src/ui/chart/CandleChart';
import { FakeNet, FakeTimers } from './fake';

// What the chart was told: every applyOptions on the chart and its series,
// and the options each series was made with.
const seen = vi.hoisted(() => ({
  chart: [] as Record<string, unknown>[],
  series: [] as { kind: unknown; options: Record<string, unknown>[] }[],
  resize: [] as unknown[][],
  shots: 0,
}));

vi.mock('lightweight-charts', () => {
  // Anything not recorded answers with another stub.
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
            : k === 'then'
              ? undefined
              : stub(),
      },
    );
  };
  return {
    CandlestickSeries: 'candles',
    HistogramSeries: 'histogram',
    LineSeries: 'line',
    CrosshairMode: { Normal: 0 },
    LineStyle: { Dashed: 2, Dotted: 1, Solid: 0 },
    createSeriesMarkers: () => stub(),
    createChart: (_host: unknown, options: Record<string, unknown>) => {
      seen.chart.push(options);
      return new Proxy(
        {},
        {
          get: (_t, k) =>
            k === 'applyOptions'
              ? (o: Record<string, unknown>) => {
                  seen.chart.push(o);
                }
              : k === 'takeScreenshot'
                ? () => {
                    seen.shots += 1;
                    const c = document.createElement('canvas');
                    c.width = 1400;
                    c.height = 700;
                    return c;
                  }
                : k === 'resize'
                  ? (...a: unknown[]) => {
                      seen.resize.push(a);
                    }
                  : k === 'addSeries'
                    ? series
                    : k === 'panes'
                      ? () => []
                      : k === 'then'
                        ? undefined
                        : stub(),
        },
      );
    },
  };
});

const perp = {
  id: 42,
  symbol: 'XYZ-PERP',
  kind: 'Perpetual',
  underlying: 'XYZ',
  quote: 'USDC',
  tick: publishedFromWire('0.5'),
  lot: publishedFromWire('0.01'),
  contractSize: publishedFromWire('1'),
  minQty: 1n,
  maxQty: 200n,
  expiry: 0n,
  strike: publishedFromWire('0'),
  putCall: 'None',
  status: 'Active',
} as unknown as Instrument;

const store = {
  instrument: (id: number) => (id === 42 ? perp : undefined),
  candleSeries: () => undefined,
  candles: () => [],
  wantCandleHistory: () => undefined,
  loadCandleHistory: () => Promise.resolve(),
  mark: () => null,
  subscribe: () => () => undefined,
  version: () => 0,
} as unknown as MarketStore;

describe('the candle chart on its first mount', () => {
  beforeEach(() => {
    seen.chart.length = 0;
    seen.series.length = 0;
    vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(
      {} as unknown as CanvasRenderingContext2D,
    );
    const root = document.documentElement;
    root.style.setProperty('--chart-axis', '#010203');
    root.style.setProperty('--chart-grid', '#040506');
    root.style.setProperty('--buy-default', '#0a0b0c');
    root.style.setProperty('--sell-default', '#0d0e0f');
  });
  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
    document.documentElement.removeAttribute('style');
  });

  it("has the theme's axis, grid and candle colours, with no theme change", () => {
    const orders = new OrdersClient({
      url: 'u',
      token: 't',
      socket: new FakeNet().factory,
      timers: new FakeTimers(),
    });
    render(<CandleChart store={store} orders={orders} id={42} />);
    expect(seen.chart.length).toBeGreaterThan(0);
    const layout = seen.chart
      .map((o) => o['layout'] as { textColor?: string } | undefined)
      .filter((l) => l?.textColor !== undefined);
    expect(layout.at(-1)?.textColor).toBe('#010203');
    const grid = seen.chart
      .map((o) => o['grid'] as { vertLines?: { color?: string } } | undefined)
      .filter((g) => g?.vertLines?.color !== undefined);
    expect(grid.at(-1)?.vertLines?.color).toBe('#040506');
    const candles = seen.series.find((s) => s.kind === 'candles');
    const colours = Object.assign({}, ...(candles?.options ?? [])) as Record<string, unknown>;
    expect(colours['upColor']).toBe('#0a0b0c');
    expect(colours['downColor']).toBe('#0d0e0f');
  });
});

describe('the candle chart in print (XM8-23)', () => {
  beforeEach(() => {
    seen.chart.length = 0;
    seen.resize.length = 0;
    vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(
      {} as unknown as CanvasRenderingContext2D,
    );
    vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(1400);
    vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(700);
  });
  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    document.documentElement.removeAttribute('style');
  });
  const orders = () =>
    new OrdersClient({
      url: 'u',
      token: 't',
      socket: new FakeNet().factory,
      timers: new FakeTimers(),
    });
  const hostOf = (c: HTMLElement) => c.querySelector<HTMLElement>('[style*="--print"]');

  it('fits the drawn chart to the print box, never enlarging it', () => {
    expect(printScale(1400, 700)).toBeCloseTo(PRINT_CHART_H / 700);
    expect(printScale(2000, 300)).toBeCloseTo(PRINT_CHART_W / 2000);
    expect(printScale(800, 300)).toBe(1);
  });

  it('beforeprint: the print box sized at once, autoSize off, nothing redrawn or resized', () => {
    const { container } = render(<CandleChart store={store} orders={orders()} id={42} />);
    expect(hostOf(container)).toBeNull();
    seen.chart.length = 0;
    window.dispatchEvent(new Event('beforeprint'));
    // Only the observer is stopped: no option that redraws.
    expect(seen.chart).toEqual([{ autoSize: false }]);
    const host = hostOf(container);
    // The box: the copy, and the wrapper of the readout, pane labels and order tags.
    expect(host?.querySelector('[aria-label="chart readout"]')).not.toBeNull();
    expect(host?.querySelector('canvas[aria-hidden="true"]')).not.toBeNull();
    expect(host?.style.getPropertyValue('--print-w')).toBe('1400px');
    expect(host?.style.getPropertyValue('--print-h')).toBe('700px');
    expect(host?.style.getPropertyValue('--print-scale')).toBe(String(printScale(1400, 700)));
    expect(seen.resize).toEqual([]);
    window.dispatchEvent(new Event('afterprint'));
    expect(hostOf(container)).toBeNull();
    expect(seen.chart.at(-1)).toEqual({ autoSize: true });
  });

  it('the print media query alone does the same; afterprint while it matches waits for it', () => {
    const target = new EventTarget();
    const mql = {
      matches: false,
      addEventListener: (t: string, l: EventListener) => {
        target.addEventListener(t, l);
      },
      removeEventListener: (t: string, l: EventListener) => {
        target.removeEventListener(t, l);
      },
    };
    vi.stubGlobal('matchMedia', (q: string) =>
      q === 'print' ? mql : { matches: false, addEventListener() {}, removeEventListener() {} },
    );
    const { container } = render(<CandleChart store={store} orders={orders()} id={42} />);
    mql.matches = true;
    target.dispatchEvent(new Event('change'));
    expect(hostOf(container)).not.toBeNull();
    window.dispatchEvent(new Event('afterprint'));
    expect(hostOf(container)).not.toBeNull();
    mql.matches = false;
    target.dispatchEvent(new Event('change'));
    expect(hostOf(container)).toBeNull();
  });

  it('a print copy of the chart, refreshed on screen (not while printing), named by its palette', () => {
    vi.useFakeTimers();
    try {
      vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue({
        drawImage: () => undefined,
      } as unknown as CanvasRenderingContext2D);
      document.documentElement.dataset['theme'] = 'cvd';
      const { container } = render(<CandleChart store={store} orders={orders()} id={42} />);
      vi.advanceTimersByTime(600);
      const shot = container.querySelector<HTMLCanvasElement>('canvas[aria-hidden="true"]');
      expect(shot?.getAttribute('data-drawn')).toBe('cvd');
      expect(shot?.width).toBe(1400);
      const before = seen.shots;
      vi.advanceTimersByTime(SHOT_INTERVAL_MS);
      expect(seen.shots).toBe(before + 1);
      // Printing: nothing is called on the chart, the copy stays as it was.
      window.dispatchEvent(new Event('beforeprint'));
      const during = seen.shots;
      vi.advanceTimersByTime(SHOT_INTERVAL_MS * 3);
      expect(seen.shots).toBe(during);
      window.dispatchEvent(new Event('afterprint'));
      vi.advanceTimersByTime(SHOT_INTERVAL_MS);
      expect(seen.shots).toBe(during + 1);
    } finally {
      delete document.documentElement.dataset['theme'];
      vi.useRealTimers();
    }
  });
});

// XM8-24: the chart asks for the run's history of its instrument, keeps
// the live trades only while it is shown, and says when the history could
// not be read. The "History needs backend" badge is gone.
describe('the candle chart and the candle history', () => {
  beforeEach(() => {
    vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(
      {} as unknown as CanvasRenderingContext2D,
    );
  });
  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  function charted(series: CandleSeries) {
    const calls: string[] = [];
    const s = {
      ...(store as unknown as Record<string, unknown>),
      candleSeries: () => series,
      wantCandleHistory: (id: number, on: boolean) => {
        calls.push(`want ${String(id)} ${String(on)}`);
      },
      loadCandleHistory: (id: number) => {
        calls.push(`load ${String(id)} ${String(series.generation())}`);
        return Promise.resolve();
      },
    } as unknown as MarketStore;
    const orders = new OrdersClient({
      url: 'u',
      token: 't',
      socket: new FakeNet().factory,
      timers: new FakeTimers(),
    });
    return { calls, view: render(<CandleChart store={s} orders={orders} id={42} />) };
  }

  it('wants and loads the history, and lets go on unmount', () => {
    const series = new CandleSeries();
    series.restart(5n);
    const { calls, view } = charted(series);
    expect(calls).toEqual(['want 42 true', 'load 42 1']);
    expect(screen.queryByText('History')).toBeNull();
    view.unmount();
    expect(calls.at(-1)).toBe('want 42 false');
  });

  it('says when the history is loading and when it is unavailable', () => {
    const series = new CandleSeries();
    series.restart(5n);
    series.loading(series.generation());
    const { view } = charted(series);
    expect(screen.getByText('Loading history')).toBeTruthy();
    view.unmount();
    series.unavailable(series.generation());
    charted(series);
    expect(screen.getByText('History unavailable')).toBeTruthy();
  });
});

describe('QA: order lines, the time axis and the indicator chips', () => {
  beforeEach(() => {
    seen.chart.length = 0;
    seen.series.length = 0;
    vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(
      {} as unknown as CanvasRenderingContext2D,
    );
  });
  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });
  const orders = () =>
    new OrdersClient({
      url: 'u',
      token: 't',
      socket: new FakeNet().factory,
      timers: new FakeTimers(),
    });

  it('the price range is the candles alone: no order price widens it (14)', () => {
    render(<CandleChart store={store} orders={orders()} id={42} />);
    const candles = seen.series.find((s) => s.kind === 'candles');
    const options = Object.assign({}, ...(candles?.options ?? [])) as Record<string, unknown>;
    expect(options['autoscaleInfoProvider']).toBeUndefined();
  });

  it('the newest bar stands clear of the price scale by half a time label (9)', () => {
    render(<CandleChart store={store} orders={orders()} id={42} />);
    const t = seen.chart[0]?.['timeScale'] as { barSpacing: number; rightOffset: number };
    expect(t.rightOffset * t.barSpacing).toBe(TIME_LABEL_ROOM_PX);
    // Half of "09:33:15" at the axis's 11 px mono (about 6.6 px a digit).
    expect(TIME_LABEL_ROOM_PX).toBeGreaterThanOrEqual(Math.ceil((8 * 6.6) / 2));
  });

  it('chips that do not fit are in a "+N" menu, none goes silently (30)', () => {
    vi.spyOn(HTMLElement.prototype, 'offsetTop', 'get').mockImplementation(function (
      this: HTMLElement,
    ) {
      // RSI 14 and MACD wrapped onto the group's hidden second line.
      return this.textContent === 'RSI 14' || this.textContent === 'MACD' ? 36 : 0;
    });
    render(<CandleChart store={store} orders={orders()} id={42} />);
    const more = screen.getByRole('button', { name: '2 more indicators' });
    expect(more.textContent).toContain('+2');
    fireEvent.click(more);
    const menu = screen.getByRole('menu', { name: '2 more indicators' });
    expect(
      [...menu.querySelectorAll('[role="menuitemcheckbox"]')].map((b) => b.textContent),
    ).toEqual(['RSI 14', 'MACD']);
  });
});

// The chart at 15m reads the timeframe's own history: the indicators have
// their bars, not the nine 15m bars two hours of one second bars made.
describe('a timeframe above one second reads its own history', () => {
  beforeEach(() => {
    vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(
      {} as unknown as CanvasRenderingContext2D,
    );
    localStorage.setItem('xynthex.chart.v1', JSON.stringify({ tf: 900 }));
  });
  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
    localStorage.removeItem('xynthex.chart.v1');
  });
  const S = 1_000_000_000n;
  const T0 = 1_806_019_200n * S;

  /** Two hours of one second bars (nine 15m buckets), and a 15m series of `n` merged bars. */
  function series(n: number) {
    const base = new CandleSeries();
    for (let i = 0n; i < 7_200n; i += 60n)
      base.add(T0 + 2_000n * 900n * S + (450n + i) * S, 1_000n as Ticks, 1n as Lots);
    const frame = new CandleSeries(900, FRAME_KEPT, FRAME_AUTO);
    frame.restart(5n);
    const live = new CandleSeries(900, FRAME_KEPT);
    for (let i = 0n; i < BigInt(n); i++)
      live.add(T0 + i * 900n * S, (1_000n + (i % 7n)) as Ticks, 1n as Lots);
    return { base, frame, history: live.bars() };
  }

  function show(base: CandleSeries, frame: CandleSeries) {
    const calls: string[] = [];
    const s = {
      ...(store as unknown as Record<string, unknown>),
      candleSeries: (_id: number, tf = 1) => (tf === 900 ? frame : base),
      candles: () => base.bars(),
      wantCandleHistory: (id: number, on: boolean, tf?: number) => {
        calls.push(`want ${String(id)} ${String(on)} ${String(tf)}`);
      },
      loadCandleHistory: (id: number, tf?: number) => {
        calls.push(`load ${String(id)} ${String(tf)}`);
        return Promise.resolve();
      },
    } as unknown as MarketStore;
    const orders = new OrdersClient({
      url: 'u',
      token: 't',
      socket: new FakeNet().factory,
      timers: new FakeTimers(),
    });
    return { calls, view: render(<CandleChart store={s} orders={orders} id={42} />) };
  }

  it('offers 1h, 4h and 1d', () => {
    const { base, frame } = series(0);
    show(base, frame);
    const group = screen.getByRole('group', { name: 'timeframe' });
    expect([...group.querySelectorAll('button')].map((b) => b.textContent)).toEqual([
      '1s',
      '5s',
      '15s',
      '1m',
      '5m',
      '15m',
      '1h',
      '4h',
      '1d',
    ]);
  });

  it('until the 15m history merges the one second bars stand in; then the indicators have their bars', () => {
    const { base, frame, history } = series(600);
    const first = show(base, frame);
    expect(first.calls).toEqual(['want 42 true 900', 'load 42 900']);
    // Nine 15m bars from two hours of one second bars: the indicators wait.
    expect(screen.getAllByText('needs 20 bars (9)').length).toBeGreaterThan(0);
    first.view.unmount();
    expect(
      frame.mergeHistory(frame.generation(), {
        bars: history,
        older: true,
        cut: 9n,
        viewSeq: 9n,
        runId: 'r',
        sinceT: T0,
        volume: 0n as Lots,
        pq: 0n,
      }),
    ).toBe('merged');
    show(base, frame);
    expect(screen.queryByText(/needs \d+ bars/)).toBeNull();
  });
});
