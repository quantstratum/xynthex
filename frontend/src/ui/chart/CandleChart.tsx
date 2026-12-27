// The candle chart of the trading screen (XM8-02), on lightweight-charts
// (Apache-2.0; its NOTICE asks for a TradingView attribution with a link,
// given as a small corner link instead of the logo on the canvas). Values become
// numbers only in `geometry.ts`; every value shown as text (the OHLC
// readout, the order and position lines) is formatted by `units.ts` from
// ticks and lots, and the indicator readouts are labelled as geometry.
//
// Candles come from the run's history (`GET /api/v1/candles`, XM8-24) and
// the live trades after its cut (`store/candles.ts`), on simulated time.
//
// The chart is built once per instrument and run. A new trade updates the
// last bar of each series; the data is set again only when the timeframe
// changes, a pane is added, or a bar other than the last one changed (the
// series' shape). Overlays are shown and hidden in place, so the zoom and
// scroll survive; colours are read once per theme. A timeframe's first
// bars are fitted to the width (QA N22, `barFit.ts`): few bars drawn wider,
// many at the default spacing with the newest at the right.

import {
  CandlestickSeries,
  type AutoscaleInfo,
  createChart,
  createSeriesMarkers,
  CrosshairMode,
  HistogramSeries,
  LineSeries,
  LineStyle,
  type IChartApi,
  type IPriceLine,
  type ISeriesApi,
  type ISeriesMarkersPluginApi,
  type SeriesMarker,
  type Time,
  type UTCTimestamp,
} from 'lightweight-charts';
import {
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
  type RefObject,
} from 'react';
import type { OrdersClient } from '../../client/orders';
import type { FillEvent } from '../../store/account';
import {
  aggregate,
  bucketOf,
  candleAt,
  runBars,
  timeframeLabel,
  TIMEFRAMES,
  type Timeframe,
} from '../../store/candles';
import type { Instrument, MarketStore } from '../../store/market';
import { averagePrice, positionStats, unrealized } from '../../store/pnl';
import {
  groupThousands,
  formatGeometry,
  formatSimTime,
  secondsToNs,
  type Lots,
  showPrice,
  showPriceGeometry,
  showQuantity,
  showExact,
  showSignedMoney,
  priceDecimals,
  formatExact,
  ratioOf,
  shownSign,
  MONEY_DECIMALS,
  type Exact,
  type PublishedDecimal,
  type Ticks,
} from '../../units';
import type { InstrumentId } from '../../wire/messages';
import { underlyingStep } from '../contract';
import { useStoreKey } from '../hooks';
import type { OrderSide, PositionSide } from '../../wire/orders';
import { legText, namesLeg } from '../legs';
import { cancelName, triggerShort } from '../triggerText';
import { Icon } from '../Icon';
import { signTone } from '../tone';
import { Dropdown } from '../popover';
import { themeStorage, useThemeName } from '../theme';
import {
  BAR_SPACING_PX,
  fitBarSpacing,
  shouldFit,
  TIME_LABEL_ROOM_PX,
  type BarFit,
} from './barFit';
import {
  OVERLAY_IDS,
  readChartPrefs,
  writeChartPrefs,
  type ChartKind,
  type Overlay,
} from './chartPrefs';
import {
  barGeometry,
  sumsGeometry,
  exactGeometry,
  axisMoved,
  rangeWithLevels,
  tickLabelsClearOf,
  priceGeometry,
  scaleOf,
  toSeconds,
  type BarGeometry,
  type Scale,
} from './geometry';
import { bollinger, ema, macd, rsi, vwap, type Line } from './indicators';
import styles from './CandleChart.module.css';
import ui from '../ui.module.css';

/** The chart's printed height at most, in CSS px. */
export const PRINT_CHART_H = 440;
/** The widest the chart prints, in CSS px: an A4 or Letter landscape page at the page's 85% print scale. */
export const PRINT_CHART_W = 1120;

/** How often the print copy of the chart is refreshed while on screen. */
export const SHOT_INTERVAL_MS = 3000;

/** The scale that fits a chart drawn at `w` x `h` px into the print box (never enlarged). */
export function printScale(w: number, h: number): number {
  if (w <= 0 || h <= 0) return 1;
  return Math.min(1, PRINT_CHART_H / h, PRINT_CHART_W / w);
}

/** Candles, or a line through the closes (the chart type dropdown). */
export type { ChartKind, Overlay } from './chartPrefs';

const OVERLAYS: readonly { id: Overlay; label: string; title?: string }[] = [
  {
    id: 'vwap',
    label: 'VWAP',
    title: 'VWAP of the run: every trade since its first, the bars before those shown included',
  },
  { id: 'ema20', label: 'EMA 20' },
  { id: 'ema50', label: 'EMA 50' },
  { id: 'bb', label: 'BB 20·2' },
  { id: 'vol', label: 'Vol' },
  { id: 'rsi', label: 'RSI 14' },
  { id: 'macd', label: 'MACD' },
];

/**
 * RSI has its own scale in whole points, and no tick labels: its axis shows
 * only the 70 and 30 level tags and the value tag, as the design does.
 */
const RSI_FORMAT = {
  type: 'custom' as const,
  formatter: (v: number) => formatGeometry(v, 0),
  tickmarksFormatter: (prices: number[]) => prices.map(() => ''),
  minMove: 1,
};
/** Room between the panes: a label at a pane's edge never meets the next pane's. */
const PANE_MARGINS = { top: 0.12, bottom: 0.12 } as const;
const RSI_LEVELS = [70, 30] as const;
/** An axis tag's height at the chart's 11 px font (measured at 3x: 17 px). */
const TAG_PX = 17;
/**
 * How near a tick label's centre may come to a drawn tag's centre, in px:
 * half a tag (8.5) and half the digits (about 4) touch at 12.5.
 */
const CLEAR_PX = 13;
/** Half a tick label's height at the 11 px font: nearer a pane's edge than this, the pane cuts it. */
const LABEL_HALF_PX = 7;

type MacdHandles = { hist: ISeriesApi<'Histogram'>; macd: LineApi; signal: LineApi };

/** The y of the MACD and signal value tags: their last visible bars, as the axis draws them. */
function macdTagYs(m: MacdHandles): number[] {
  return [m.macd, m.signal].flatMap((s) => {
    const d = s.lastValueData(false);
    if (d.noData) return [];
    const y = s.priceToCoordinate(d.price);
    return y === null ? [] : [y];
  });
}

/**
 * Where the MACD axis stands, in px: the value tags' y and the scale (the
 * y of 0 and of 1). Read after a draw, outside the chart's own tick pass,
 * where the coordinates are settled.
 */
interface MacdAxis {
  readonly tagYs: readonly number[];
  readonly y0: number;
  readonly y1: number;
  /** The pane's middle: of two close tags, the one farther from it moves. */
  readonly mid: number;
  /** The pane's height: a tick label at its top or bottom edge is left out. */
  readonly height: number;
}

function macdAxis(m: MacdHandles): MacdAxis | null {
  const y0 = m.hist.priceToCoordinate(0);
  const y1 = m.hist.priceToCoordinate(1);
  if (y0 === null || y1 === null) return null;
  const height = m.hist.getPane().getHeight();
  return { tagYs: macdTagYs(m), y0, y1, mid: height / 2, height };
}

/**
 * Makes the MACD tick labels again when a tag or the scale has moved by
 * more than 2 px, or a tag came or went: a new format object on the
 * histogram, the series whose format the axis takes (the chart caches its
 * tick labels until that format changes).
 */
function refreshMacdTicks(
  h: { readonly current: Handles | null },
  last: { current: number[] | null },
): void {
  const m = h.current?.macd ?? null;
  if (m === null) return;
  const axis = macdAxis(m);
  if (axis === null) return;
  const now = [...axis.tagYs, axis.y0, axis.y1, axis.mid];
  if (!axisMoved(last.current, now)) return;
  last.current = now;
  m.hist.applyOptions({ priceFormat: macdFormat(axis) });
}

/** One refresh on the next frame: a later call replaces a pending one. */
function scheduleMacdTicks(
  h: { readonly current: Handles | null },
  last: { current: number[] | null },
  frame: { current: number },
): void {
  if (frame.current !== 0) cancelAnimationFrame(frame.current);
  frame.current = requestAnimationFrame(() => {
    refreshMacdTicks(h, last);
  });
}

/**
 * MACD's scale in two decimals; with the axis known, a tick label within a
 * tag's height of a value tag is left out.
 */
function macdFormat(axis: MacdAxis | null) {
  return {
    type: 'custom' as const,
    formatter: (v: number) => formatGeometry(v, 2),
    tickmarksFormatter: (prices: number[]) =>
      axis === null
        ? prices.map((p) => formatGeometry(p, 2))
        : tickLabelsClearOf(
            prices,
            (p) => axis.y0 + (axis.y1 - axis.y0) * p,
            axis.tagYs,
            {
              tagPx: TAG_PX,
              clearPx: CLEAR_PX,
              mid: axis.mid,
              height: axis.height,
              edgePx: LABEL_HALF_PX,
            },
            2,
          ),
    minMove: 0.01,
  };
}

/** Whether a 2D canvas exists (not in jsdom, not in a browser without one). */
function canDraw(): boolean {
  try {
    return document.createElement('canvas').getContext('2d') !== null;
  } catch {
    return false;
  }
}

interface Lines {
  readonly vwap: Line;
  readonly ema20: Line;
  readonly ema50: Line;
  readonly bb: ReturnType<typeof bollinger>;
  readonly rsi: Line;
  readonly macd: ReturnType<typeof macd>;
}

function indicators(
  g: readonly BarGeometry[],
  seed: { readonly pq: number; readonly volume: number },
  run: readonly { readonly pq: number; readonly volume: number }[],
): Lines {
  const close = g.map((b) => b.close);
  return {
    // The run's VWAP: each bar's own run trades only (XM9-M1b).
    vwap: vwap(
      run.map((b) => b.pq),
      run.map((b) => b.volume),
      seed,
    ),
    ema20: ema(close, 20),
    ema50: ema(close, 50),
    bb: bollinger(close, 20, 2),
    rsi: rsi(close, 14),
    macd: macd(close, 12, 26, 9),
  };
}

export interface CandleChartProps {
  readonly store: MarketStore;
  readonly orders: OrdersClient;
  readonly id: InstrumentId;
}

/**
 * The chart panel: toolbar, candles and panes. No drawing tools column:
 * the tools do not exist yet, and disabled buttons read as working ones
 * (QA 50); the chart takes the width.
 */
export function CandleChart({ store, orders, id }: CandleChartProps) {
  const version = useStoreKey(store, `trades:${id}`);
  useStoreKey(store, `instrument:${id}`);
  // Kept across instruments and reloads (chartPrefs.ts).
  const [initial] = useState(() => readChartPrefs(themeStorage()));
  const [tf, setTf] = useState<Timeframe>(initial.tf);
  const [on, setOn] = useState<ReadonlySet<Overlay>>(() => new Set<Overlay>(initial.overlays));
  const [hover, setHover] = useState<number | null>(null);
  /** The legend over the price pane: the order tags keep clear of it (QA 56). */
  const readoutRef = useRef<HTMLDivElement>(null);
  // A narrow chart, or a short price pane, has the legend on one line (QA
  // 60): the OHLC and the change, with a toggle for the rest (shown on
  // hover too). At 768 x 757 five lines covered a third of the pane.
  const [legendOpen, setLegendOpen] = useState(false);
  // The oscillator panes that fit at 60 px each under a 240 px price pane;
  // the others fold into chips the user can expand (QA 69: on an option,
  // over the chain, RSI and MACD were squashed to 25 px each). The chips
  // stand in a strip under the chart that the canvas gives its height to
  // (QA r14: over the price pane they covered the volume bars). The box
  // measured holds the canvas and the strip, so its height does not
  // change when the strip comes or goes.
  const stageRef = useRef<HTMLDivElement>(null);
  const stage = useBoxSize(stageRef);
  const [unfolded, setUnfolded] = useState<Oscillator | null>(null);
  const { fold, canvas } = useMemo(
    () =>
      foldWithStrip(
        stage.height,
        OSCILLATORS.filter((o) => on.has(o)),
        unfolded,
      ),
    [stage.height, on, unfolded],
  );
  const box = { width: stage.width, height: canvas };
  // The overlays the canvas draws: the folded oscillators are not among them.
  const paned = useMemo(
    () => new Set([...on].filter((o) => !(fold.folded as readonly string[]).includes(o))),
    [on, fold],
  );
  const tight = tightLegend(box.width, box.height, fold.paned.length);
  const collapsed = tight && !legendOpen;
  const [kind, setKind] = useState<ChartKind>(initial.kind);
  useEffect(() => {
    writeChartPrefs(themeStorage(), {
      tf,
      overlays: OVERLAY_IDS.filter((o) => on.has(o)),
      kind,
    });
  }, [tf, on, kind]);
  const [expanded, setExpanded] = useState(false);
  // The page's scroll position when the chart was expanded (read before
  // the stylesheet hides the root's overflow, which drops it).
  const scrollAtExpand = useRef(0);
  const chips = useRef<HTMLSpanElement>(null);
  const clipped = useClippedInert(chips);
  const panelRef = useRef<HTMLElement>(null);
  const expandRef = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (!expanded) return;
    // The page under the expanded chart does not scroll: the position it
    // had comes back when the chart is restored.
    const y = scrollAtExpand.current;
    // Everything but the chart is inert while it covers the page: Tab and
    // the pointer stay in the chart (the siblings of the chart and of each
    // of its ancestors, back as they were on restore).
    const made: HTMLElement[] = [];
    for (
      let n: HTMLElement | null = panelRef.current;
      n !== null && n !== document.body;
      n = n.parentElement
    ) {
      const parent: HTMLElement | null = n.parentElement;
      if (parent === null) break;
      for (const sib of Array.from(parent.children)) {
        if (sib === n || !(sib instanceof HTMLElement) || sib.inert) continue;
        sib.inert = true;
        made.push(sib);
      }
    }
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setExpanded(false);
      if (e.key !== 'Tab' || panelRef.current === null) return;
      // Tab wraps inside the chart: from its last control to its first, and back.
      const all = [
        ...panelRef.current.querySelectorAll<HTMLElement>(
          'a[href], button:not(:disabled), input:not(:disabled), select:not(:disabled), [tabindex]:not([tabindex="-1"])',
        ),
      ].filter((el) => el.getClientRects().length > 0 && el.closest('[inert]') === null);
      const first = all[0];
      const last = all.at(-1);
      if (first === undefined || last === undefined) return;
      const at = document.activeElement;
      const inside = at !== null && panelRef.current.contains(at);
      if (e.shiftKey ? at === first || !inside : at === last || !inside) {
        e.preventDefault();
        (e.shiftKey ? last : first).focus();
      }
    };
    document.addEventListener('keydown', onKey);
    // A focus that still lands outside (an element added after the expand,
    // as the skip link re-rendered, or Tab wrapping past the page's end)
    // comes back to the chart's expand button: Tab never leaves the chart.
    const onFocusIn = (e: FocusEvent) => {
      const t = e.target as Node | null;
      if (t !== null && panelRef.current !== null && !panelRef.current.contains(t)) {
        expandRef.current?.focus({ preventScroll: true });
      }
    };
    document.addEventListener('focusin', onFocusIn);
    const button = expandRef.current;
    return () => {
      document.removeEventListener('keydown', onKey);
      document.removeEventListener('focusin', onFocusIn);
      for (const sib of made) sib.inert = false;
      // Back to the expand button (it stays: the same button restores).
      button?.focus({ preventScroll: true });
      requestAnimationFrame(() => {
        window.scrollTo(0, y);
      });
    };
  }, [expanded]);
  const toggle = (o: Overlay) => {
    setOn((prev) => {
      const next = new Set(prev);
      if (next.has(o)) next.delete(o);
      else next.add(o);
      return next;
    });
  };
  const instrument = store.instrument(id);
  const series = store.candleSeries(id);
  const baseShape = series?.shape() ?? 0;
  // A timeframe above one second has its own series, read from the server
  // at that timeframe: its history reaches back as far as the store
  // holds, not only the one second bars kept (two hours). Until its first
  // page merges, the one second bars stand in for it.
  const frame = tf === 1 ? series : store.candleSeries(id, tf);
  const framed = tf !== 1 && frame !== undefined && frame.hasHistory();
  // The bars' change signal: of the series the bars come from (two ranges,
  // so a switch between them is a change too).
  const shape = framed ? frame.shape() * 2 + 1 : baseShape * 2;
  // The run's history before this client's trades (XM8-24): loaded for
  // each generation of the series (a new subscription or resnapshot).
  const generation = series?.generation() ?? -1;
  const frameGeneration = frame?.generation() ?? -1;
  const historyState = (tf === 1 ? series : frame)?.historyState() ?? 'none';
  useEffect(() => {
    store.wantCandleHistory(id, true, tf);
    return () => {
      store.wantCandleHistory(id, false, tf);
    };
  }, [store, id, tf]);
  useEffect(() => {
    if (generation >= 0) void store.loadCandleHistory(id, tf);
  }, [store, id, tf, generation, frameGeneration]);
  const bars = useMemo(
    () => (framed ? frame.bars().slice() : aggregate(store.candles(id), tf)),
    // `version` and `shape` are the store's change signals.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [store, id, tf, version, shape, framed],
  );
  // Scrolled back to the oldest bars: the next older page of the timeframe.
  const older = () => {
    const s = tf === 1 ? series : frame;
    if (s?.hasOlder() === true) void store.loadOlderCandles(id, tf);
  };
  const drawable = useMemo(() => canDraw(), []);
  const scale = useMemo(
    () => (instrument === undefined ? null : scaleOf(instrument.tick, instrument.lot)),
    [instrument],
  );
  const g = useMemo(
    () => (scale === null ? null : bars.map((b) => barGeometry(b, scale))),
    [bars, scale],
  );
  // The VWAP is the run's: the totals' sums less the run's bars held are
  // the run's trades before them (older pages not loaded yet, or
  // trimmed). Bars of earlier runs (the history store's) are not the
  // run's and count for nothing.
  const firstT = series?.totals()?.firstT;
  const seed = useMemo(() => {
    const totals = series?.totals() ?? null;
    if (scale === null || totals === null) return { pq: 0, volume: 0 };
    let pq = totals.pq;
    let volume: bigint = totals.volume;
    for (const b of runBars(store.candles(id), totals.firstT)) {
      pq -= b.pq;
      volume -= b.volume;
    }
    return sumsGeometry(pq > 0n ? pq : 0n, volume > 0n ? volume : 0n, scale);
    // `version` and `shape` are the store's change signals.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [store, id, scale, version, baseShape]);
  const run = useMemo(() => {
    if (scale === null) return [];
    const own = new Map(
      aggregate(runBars(store.candles(id), firstT), tf).map((b) => [b.t, barGeometry(b, scale)]),
    );
    return bars.map((b) => own.get(b.t) ?? { pq: 0, volume: 0 });
  }, [store, id, tf, scale, firstT, bars]);
  const lines = useMemo(() => (g === null ? null : indicators(g, seed, run)), [g, seed, run]);

  const shown = hover === null ? bars.at(-1) : candleAt(bars, secondsToNs(hover));
  const at = shown === undefined ? -1 : bars.indexOf(shown);
  const d = instrument === undefined ? 2 : priceDecimals(instrument.tick);

  return (
    <section
      ref={panelRef}
      className={`${ui.panel} ${styles.panel}`}
      aria-label="chart"
      data-expanded={expanded}
    >
      <div className={styles.toolbar}>
        <span role="group" aria-label="timeframe" className={styles.group}>
          {TIMEFRAMES.map((s) => (
            <button
              key={s}
              type="button"
              className={ui.chip}
              aria-pressed={tf === s}
              onClick={() => {
                setTf(s);
              }}
            >
              {timeframeLabel(s)}
            </button>
          ))}
        </span>
        <span className={styles.divider} />
        <Dropdown
          title={`Chart type: ${kind === 'candles' ? 'candles' : 'line'}`}
          label={<Icon name={kind === 'candles' ? 'candles' : 'chart-line'} />}
        >
          {(close) =>
            (['candles', 'line'] as const).map((k) => (
              <button
                key={k}
                type="button"
                role="menuitemradio"
                aria-checked={kind === k}
                onClick={() => {
                  setKind(k);
                  close();
                }}
              >
                <Icon name={k === 'candles' ? 'candles' : 'chart-line'} />
                {k === 'candles' ? 'Candles' : 'Line (close)'}
              </button>
            ))
          }
        </Dropdown>
        <span className={styles.divider} />
        <Dropdown title="Indicators" label={<Icon name="chart-line" />}>
          {() =>
            OVERLAYS.map((o) => (
              <button
                key={o.id}
                type="button"
                role="menuitemcheckbox"
                aria-checked={on.has(o.id)}
                title={o.title}
                onClick={() => {
                  toggle(o.id);
                }}
              >
                {o.label}
              </button>
            ))
          }
        </Dropdown>
        <span
          ref={chips}
          role="group"
          aria-label="indicators"
          className={`${styles.group} ${styles.studyChips}`}
        >
          {OVERLAYS.map((o) => (
            <button
              key={o.id}
              type="button"
              className={ui.chip}
              aria-pressed={on.has(o.id)}
              title={o.title}
              onClick={() => {
                toggle(o.id);
              }}
            >
              {o.label}
            </button>
          ))}
        </span>
        {clipped > 0 && (
          // The chips that did not fit (the last ones: they wrap in order).
          <Dropdown
            title={`${String(clipped)} more indicator${clipped === 1 ? '' : 's'}`}
            label={<span className={styles.more}>+{clipped}</span>}
          >
            {() =>
              OVERLAYS.slice(OVERLAYS.length - clipped).map((o) => (
                <button
                  key={o.id}
                  type="button"
                  role="menuitemcheckbox"
                  aria-checked={on.has(o.id)}
                  title={o.title}
                  onClick={() => {
                    toggle(o.id);
                  }}
                >
                  {o.label}
                </button>
              ))
            }
          </Dropdown>
        )}
        <span className={ui.spacer} />
        {historyState === 'loading' && <span className={styles.historyNote}>Loading history</span>}
        {historyState === 'unavailable' && (
          <span
            className={styles.historyNote}
            title="The run's earlier candles could not be read; the chart shows the trades since connecting"
          >
            History unavailable
          </span>
        )}
        <button
          type="button"
          ref={expandRef}
          className={styles.expand}
          aria-pressed={expanded}
          aria-label={expanded ? 'restore the chart' : 'expand the chart'}
          title={expanded ? 'Restore (Esc)' : 'Expand the chart'}
          onClick={() => {
            if (!expanded) scrollAtExpand.current = window.scrollY;
            setExpanded((e) => !e);
          }}
        >
          <Icon name="expand" />
        </button>
      </div>
      <div className={styles.stage} ref={stageRef}>
        <div className={styles.body}>
          <div className={styles.printBox}>
            <div className={styles.canvasWrap}>
              <div
                role="group"
                ref={readoutRef}
                className={styles.readout}
                aria-label="chart readout"
                data-chart-figures=""
                data-tight={tight}
                data-collapsed={collapsed}
              >
                {instrument !== undefined && (
                  <span className={styles.legendHead}>
                    <span className={ui.label}>
                      {instrument.symbol} · {timeframeLabel(tf)}
                    </span>
                    {shown === undefined ? (
                      <span className={ui.muted}>No trades since connecting.</span>
                    ) : (
                      <span className={ui.num}>
                        <span className={styles.wide}>
                          <span className={ui.muted}>O</span>{' '}
                          <span data-figure="">{showPrice(shown.open, instrument.tick)}</span>{' '}
                          <span className={ui.muted}>H</span>{' '}
                          <span data-figure="">{showPrice(shown.high, instrument.tick)}</span>{' '}
                          <span className={ui.muted}>L</span>{' '}
                          <span data-figure="">{showPrice(shown.low, instrument.tick)}</span>{' '}
                        </span>
                        <span className={ui.muted}>C</span>{' '}
                        <span
                          className={shown.close >= shown.open ? ui.buy : ui.sell}
                          data-figure=""
                        >
                          {showPrice(shown.close, instrument.tick)}
                        </span>{' '}
                        <span
                          className={
                            shown.close >= (bars[at - 1]?.close ?? shown.open) ? ui.buy : ui.sell
                          }
                          data-figure=""
                          data-testid="chart-change"
                        >
                          {changeText(
                            shown.close,
                            bars[at - 1]?.close ?? shown.open,
                            instrument.tick,
                          )}
                        </span>{' '}
                        <span className={styles.wide}>
                          <span className={ui.muted}>Vol</span>{' '}
                          <span data-figure="">
                            {showQuantity(shown.volume, underlyingStep(instrument))}
                          </span>
                        </span>
                      </span>
                    )}
                    {tight && (
                      <button
                        type="button"
                        className={styles.legendToggle}
                        aria-expanded={legendOpen}
                        aria-label={
                          legendOpen ? 'show less of the legend' : 'show the whole legend'
                        }
                        title={
                          legendOpen
                            ? 'Show less: the OHLC line only'
                            : 'Show the whole legend: indicators and position'
                        }
                        onClick={() => {
                          setLegendOpen((o) => !o);
                        }}
                      >
                        <Icon name="chevron-down" size={12} />
                      </button>
                    )}
                  </span>
                )}
                {lines !== null && at >= 0 && (
                  <span
                    className={`${ui.num} ${styles.studies}`}
                    title="Indicators: chart geometry, not published values"
                  >
                    {on.has('vwap') && (
                      <span style={{ color: 'var(--chart-vwap)' }}>
                        VWAP <span data-figure="">{studyText(lines.vwap[at], d, 1, at)}</span>
                      </span>
                    )}
                    {on.has('ema20') && (
                      <span style={{ color: 'var(--chart-ema-fast)' }}>
                        EMA 20 <span data-figure="">{studyText(lines.ema20[at], d, 20, at)}</span>
                      </span>
                    )}
                    {on.has('ema50') && (
                      <span style={{ color: 'var(--chart-ema-slow)' }}>
                        EMA 50 <span data-figure="">{studyText(lines.ema50[at], d, 50, at)}</span>
                      </span>
                    )}
                    {on.has('bb') && (
                      <span className={ui.muted}>
                        BB{' '}
                        <span data-figure="">
                          {lines.bb.upper[at] === undefined || lines.bb.upper[at] === null
                            ? studyText(null, d, 20, at)
                            : `${groupThousands(formatGeometry(lines.bb.upper[at], d))} / ${groupThousands(formatGeometry(lines.bb.lower[at], d))}`}
                        </span>
                      </span>
                    )}
                  </span>
                )}
                {instrument !== undefined && (
                  <PositionLegend orders={orders} store={store} instrument={instrument} />
                )}
              </div>
              {!drawable ||
              instrument === undefined ||
              g === null ||
              lines === null ||
              scale === null ? (
                <p className={ui.empty}>The chart needs a canvas.</p>
              ) : (
                <Canvas
                  instrument={instrument}
                  scale={scale}
                  g={g}
                  lines={lines}
                  on={paned}
                  kind={kind}
                  tf={tf}
                  shape={shape}
                  runFrom={firstT}
                  onOlder={older}
                  orders={orders}
                  store={store}
                  onHover={setHover}
                  at={at}
                  legend={readoutRef}
                />
              )}
            </div>
          </div>
        </div>
        {hasChips(fold) && (
          <FoldedPanes
            fold={fold}
            onExpand={setUnfolded}
            onFold={() => {
              setUnfolded(null);
            }}
          />
        )}
      </div>
    </section>
  );
}

interface CanvasProps {
  readonly instrument: Instrument;
  readonly scale: Scale;
  readonly g: readonly BarGeometry[];
  readonly lines: Lines;
  readonly on: ReadonlySet<Overlay>;
  readonly kind: ChartKind;
  readonly tf: Timeframe;
  readonly shape: number;
  readonly runFrom: bigint | undefined;
  /** The chart scrolled back to its oldest bars: older ones may be read. */
  readonly onOlder: () => void;
  readonly orders: OrdersClient;
  readonly store: MarketStore;
  readonly onHover: (t: number | null) => void;
  /** The bar the legends read (hovered or last), from 0, or -1. */
  readonly at: number;
  /** The legend (the readout over the price pane): the order tags stand clear of it (QA 56). */
  readonly legend: RefObject<HTMLDivElement | null>;
}

/** The theme's colours, read once per theme (not per trade or per fill). */
interface Palette {
  readonly buy: string;
  readonly sell: string;
  readonly buyDepth: string;
  readonly sellDepth: string;
  readonly axis: string;
  readonly grid: string;
  readonly border: string;
  readonly band: string;
  readonly vwap: string;
  readonly emaFast: string;
  readonly emaSlow: string;
  readonly accent: string;
  readonly secondary: string;
  readonly primary: string;
  readonly hover: string;
  readonly font: string;
}

/** The theme's colours on the chart and its series (not the histogram bars: they come with the data). */
function applyPalette(x: Handles, p: Palette): void {
  x.chart.applyOptions({
    layout: { textColor: p.axis, fontFamily: p.font, panes: { separatorColor: p.border } },
    grid: { vertLines: { color: p.grid }, horzLines: { color: p.grid } },
    rightPriceScale: { borderColor: p.border },
    timeScale: { borderColor: p.border },
  });
  x.candles.applyOptions({
    upColor: p.buy,
    downColor: p.sell,
    wickUpColor: p.buy,
    wickDownColor: p.sell,
  });
  x.closeLine.applyOptions({ color: p.accent });
  x.vwap.applyOptions({ color: p.vwap });
  x.ema20.applyOptions({ color: p.emaFast });
  x.ema50.applyOptions({ color: p.emaSlow });
  for (const s of [x.bbUpper, x.bbLower, x.bbMid]) s.applyOptions({ color: p.band });
  if (x.rsi !== null) {
    x.rsi.line.applyOptions({ color: p.accent });
    for (const l of x.rsi.levels) l.applyOptions({ color: p.band });
  }
  if (x.macd !== null) {
    x.macd.macd.applyOptions({ color: p.emaSlow });
    x.macd.signal.applyOptions({ color: p.emaFast });
  }
}

function readPalette(): Palette {
  const css = getComputedStyle(document.documentElement);
  const v = (name: string, fallback: string) => {
    const x = css.getPropertyValue(name).trim();
    return x === '' ? fallback : x;
  };
  return {
    buy: v('--buy-default', '#22c38e'),
    sell: v('--sell-default', '#f4516c'),
    buyDepth: v('--buy-depth', '#22c38e38'),
    sellDepth: v('--sell-depth', '#f4516c38'),
    axis: v('--chart-axis', '#858d9b'),
    grid: v('--chart-grid', '#191d24'),
    border: v('--border-subtle', '#191d24'),
    band: v('--chart-band', '#8a92a0'),
    vwap: v('--chart-vwap', '#b3a8ff'),
    emaFast: v('--chart-ema-fast', '#f5b83d'),
    emaSlow: v('--chart-ema-slow', '#33c7e0'),
    accent: v('--accent-text', '#b3a8ff'),
    secondary: v('--text-secondary', '#b3b9c4'),
    primary: v('--text-primary', '#f5f6f8'),
    hover: v('--bg-hover', '#20252d'),
    font: v('--font-num', 'monospace'),
  };
}

type LineApi = ISeriesApi<'Line'>;

interface Handles {
  readonly chart: IChartApi;
  readonly candles: ISeriesApi<'Candlestick'>;
  /** The line chart type: a line through the closes, on the price scale. */
  readonly closeLine: LineApi;
  readonly volume: ISeriesApi<'Histogram'>;
  readonly vwap: LineApi;
  readonly ema20: LineApi;
  readonly ema50: LineApi;
  readonly bbUpper: LineApi;
  readonly bbLower: LineApi;
  readonly bbMid: LineApi;
  readonly markers: ISeriesMarkersPluginApi<Time>;
  /**
   * The last price's pill on the axis, one per price series (a hidden
   * series hides its lines): the newest bar's close always, where the
   * series' own pill shows the last visible bar's (QA 49).
   */
  readonly lastPills: readonly [IPriceLine, IPriceLine];
  rsi: { line: LineApi; levels: IPriceLine[] } | null;
  macd: MacdHandles | null;
}

const ts = (s: number): UTCTimestamp => s as UTCTimestamp;

function linePoints(
  g: readonly BarGeometry[],
  line: Line,
): { time: UTCTimestamp; value: number }[] {
  const out: { time: UTCTimestamp; value: number }[] = [];
  line.forEach((v, i) => {
    const b = g[i];
    if (v !== null && b !== undefined) out.push({ time: ts(b.time), value: v });
  });
  return out;
}

function useAccountVersion(orders: OrdersClient, key: string): number {
  return useSyncExternalStore(
    (l) => orders.account.subscribe(key, l),
    () => orders.account.version(key),
  );
}

/** The position as the chart shows it: its average on the axis, and its label. */
export interface PositionLine {
  /** The average price, two decimals finer than the tick: the line's price. */
  readonly avg: Exact;
  /** `LONG 2 · avg 999.38`: the average rounded once, at the tick. */
  readonly text: string;
  /** Unrealised PnL at the mark, or `null` with no mark. */
  readonly upnl: Exact | null;
}

/** The position on `i` at its fill-derived average, only when the fills add up (the same rule as the table); else `null`. */
export function positionLine(
  orders: OrdersClient,
  store: MarketStore,
  i: Instrument,
): PositionLine | null {
  const lots = orders.account.positionLots(i.id);
  if (lots === 0n) return null;
  const { stats, complete } = positionStats(orders.account, i.id, lots);
  if (!complete) return null;
  const avg = averagePrice(stats, i, priceDecimals(i.tick) + 2);
  const shown = averagePrice(stats, i, priceDecimals(i.tick));
  if (avg === null || shown === null) return null;
  const mark = store.mark(i.id);
  return {
    avg,
    // A hedged account's line is the net of its two legs.
    text: `${namesLeg(orders.account, i) ? 'NET ' : ''}${lots > 0n ? 'LONG' : 'SHORT'} ${showQuantity((lots < 0n ? -lots : lots) as Lots, i.lot)} · avg ${showExact(shown, priceDecimals(i.tick))}`,
    upnl: mark === null ? null : unrealized(stats, mark, i),
  };
}

/**
 * The position's label in the chart's legend, under the OHLC line: never
 * on the canvas over the newest candles or under an order's tag (QA 48).
 * The line itself keeps its price on the axis, as the last price's pill.
 */
function PositionLegend({
  orders,
  store,
  instrument,
}: {
  orders: OrdersClient;
  store: MarketStore;
  instrument: Instrument;
}) {
  useAccountVersion(orders, 'events');
  useAccountVersion(orders, 'positions');
  useAccountVersion(orders, 'session');
  useStoreKey(store, `mark:${instrument.id}`);
  const p = positionLine(orders, store, instrument);
  if (p === null) return null;
  return (
    <span
      className={`${ui.num} ${styles.position}`}
      data-testid="chart-position"
      data-chart-figures=""
    >
      <span data-figure="">{p.text}</span>
      {p.upnl !== null && (
        <>
          {' '}
          <span className={ui.muted}>· uPnL</span>{' '}
          <span className={signTone(shownSign(p.upnl, MONEY_DECIMALS))} data-figure="">
            {showSignedMoney(p.upnl)}
          </span>
        </>
      )}
    </span>
  );
}

/** Older bars are read once the view's left edge is this close to the oldest bar held. */
export const OLDER_AT_BARS = 50;

/** What the last data push covered: an update of the last bar is enough while these hold. */
export interface Pushed {
  readonly tf: Timeframe;
  readonly shape: number;
  readonly first: number | undefined;
  readonly n: number;
  readonly panes: string;
  /** The run's first trade: another one moves the VWAP of every bar (QA N74). */
  readonly runFrom: bigint | undefined;
}

/** Whether only the last bar, and one new at most, differ from what the chart holds. */
export const onlyLastBar = (was: Pushed | null, now: Pushed): was is Pushed =>
  was !== null &&
  was.tf === now.tf &&
  was.shape === now.shape &&
  was.first === now.first &&
  was.panes === now.panes &&
  was.runFrom === now.runFrom &&
  was.n > 0 &&
  (now.n === was.n || now.n === was.n + 1);

/**
 * QA N22: the bars fitted to the time scale's width (`fitBarSpacing`) when
 * `shouldFit` says so, scrolled to the newest bar with the time label's
 * room right of it, kept in bars as the chart opens it.
 */
function fitBars(x: Handles, tf: Timeframe, n: number, last: { current: BarFit | null }) {
  const t = x.chart.timeScale();
  const width = t.width();
  if (!shouldFit(last.current, tf, n, t.options().barSpacing, width)) return;
  const barSpacing = fitBarSpacing(n, width);
  const rightOffset = TIME_LABEL_ROOM_PX / barSpacing;
  t.applyOptions({ barSpacing, rightOffset });
  t.scrollToPosition(rightOffset, false);
  // As the library keeps it (it clamps to its own bounds).
  last.current = { tf, spacing: t.options().barSpacing };
}

/** The lightweight-charts canvas, built once per instrument and run. */
function Canvas({
  instrument,
  scale,
  g,
  lines,
  on,
  kind,
  tf,
  shape,
  runFrom,
  onOlder,
  orders,
  store,
  onHover,
  at,
  legend,
}: CanvasProps) {
  const el = useRef<HTMLDivElement>(null);
  const h = useRef<Handles | null>(null);
  const pushed = useRef<Pushed | null>(null);
  /** Where the MACD value tags were when its tick labels were last made. */
  const macdKey = useRef<number[] | null>(null);
  /** The one pending MACD refresh (a frame id), cancelled on unmount. */
  const macdFrame = useRef(0);
  const theme = useThemeName();
  const palette = useMemo(
    () => readPalette(),
    // Re-read when the theme changes.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [theme],
  );
  const ordersVersion = useAccountVersion(orders, 'orders');
  const triggersVersion = useAccountVersion(orders, 'triggers');
  const eventsVersion = useAccountVersion(orders, 'events');
  const positionsVersion = useAccountVersion(orders, 'positions');
  const sessionVersion = useAccountVersion(orders, 'session');
  /** The bars pushed to the chart: the newest one's logical index is this less one. */
  const barCount = useRef(0);
  /** The last fit of the bars to the width (QA N22). */
  const lastFit = useRef<BarFit | null>(null);
  /** The latest `onOlder`, for the range listener made once. */
  const olderRef = useRef(onOlder);
  useEffect(() => {
    olderRef.current = onOlder;
  });
  /** The newest bar is out of view (scrolled back): the scroll to real time button shows. */
  const [away, setAway] = useState(false);

  // Build the chart and the main pane's series once.
  useLayoutEffect(() => {
    const host = el.current;
    if (host === null) return;
    const chart = createChart(host, {
      autoSize: true,
      layout: { background: { color: 'transparent' }, fontSize: 11, attributionLogo: false },
      crosshair: { mode: CrosshairMode.Normal },
      // A finger moving up or down scrolls the page, not the chart (QA N117);
      // sideways it still moves through time.
      handleScroll: { vertTouchDrag: false },
      // The newest bar stands clear of the price scale by half a time
      // label or more: a label on it was drawn centred on the pane's edge
      // and cut ("09:3").
      timeScale: {
        timeVisible: true,
        secondsVisible: true,
        barSpacing: BAR_SPACING_PX,
        rightOffset: TIME_LABEL_ROOM_PX / BAR_SPACING_PX,
      },
      localization: {
        // Simulated time, in UTC (the axis of `SeriesChart` does the same).
        timeFormatter: (time: Time) => formatSimClock(time),
      },
    });
    // The price pane's axis grouped like the legend (1,005.00, not
    // 1005.00). Only the price series: the RSI and MACD panes keep their
    // own precision.
    const priceFormat = {
      type: 'custom' as const,
      formatter: (p: number) => showPriceGeometry(p, instrument.tick),
      minMove: scale.tick,
    };
    const candles = chart.addSeries(CandlestickSeries, {
      borderVisible: false,
      // Its pill is `lastPills`: the library's follows the last visible bar.
      lastValueVisible: false,
      // The range is the candles' alone: a price line (an order far from
      // the price) never takes part, or the candles flattened to a line to
      // keep it in view. An order out of range has a tag at the pane's edge.
      priceFormat,
    });
    const line = (style: LineStyle = LineStyle.Solid) =>
      chart.addSeries(LineSeries, {
        lineWidth: 1,
        lineStyle: style,
        priceLineVisible: false,
        lastValueVisible: false,
        crosshairMarkerVisible: false,
        priceFormat,
      });
    const volume = chart.addSeries(HistogramSeries, {
      priceScaleId: 'volume',
      priceFormat: { type: 'volume' },
      lastValueVisible: false,
      priceLineVisible: false,
    });
    volume.priceScale().applyOptions({ scaleMargins: { top: 0.8, bottom: 0 } });
    // The price pane's lowest label clear of the pane under it.
    candles.priceScale().applyOptions({ scaleMargins: { top: 0.1, bottom: PANE_MARGINS.bottom } });
    const closeLine = chart.addSeries(LineSeries, {
      lineWidth: 2,
      visible: false,
      priceLineVisible: true,
      lastValueVisible: false,
      priceFormat,
    });
    const pill = (s: ISeriesApi<'Candlestick'> | LineApi) =>
      s.createPriceLine({
        price: 0,
        lineVisible: false,
        axisLabelVisible: false,
        title: '',
      });
    h.current = {
      chart,
      candles,
      closeLine,
      volume,
      vwap: line(),
      ema20: line(),
      ema50: line(),
      bbUpper: line(LineStyle.Dashed),
      bbLower: line(LineStyle.Dashed),
      bbMid: line(LineStyle.Dotted),
      markers: createSeriesMarkers(candles, []),
      lastPills: [pill(candles), pill(closeLine)],
      rsi: null,
      macd: null,
    };
    chart.subscribeCrosshairMove((p) => {
      onHover(typeof p.time === 'number' ? p.time : null);
    });
    // Scrolled, the value tags follow the last visible bar.
    // The pending refresh's holder (an object, not a node): the cleanup
    // cancels whatever frame it holds then.
    const frame = macdFrame;
    const onRange = () => {
      scheduleMacdTicks(h, macdKey, frame);
      const range = chart.timeScale().getVisibleLogicalRange();
      setAway(lastBarOutOfView(range, barCount.current));
      if (range !== null && range.from < OLDER_AT_BARS) olderRef.current();
    };
    chart.timeScale().subscribeVisibleLogicalRangeChange(onRange);
    // The width known (`autoSize` lays the chart out after it is made) or
    // changed: the bars fitted again unless the user zoomed (QA N22).
    chart.timeScale().subscribeSizeChange(() => {
      const x = h.current;
      const at = pushed.current;
      if (x !== null && at !== null) fitBars(x, at.tf, at.n, lastFit);
    });
    return () => {
      if (frame.current !== 0) cancelAnimationFrame(frame.current);
      h.current = null;
      pushed.current = null;
      chart.remove();
    };
    // Built once: the parent keys the chart by instrument and run.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Print: a snapshot of the chart, not the live canvas. A print dialog
  // captures the page with no rendering step after `beforeprint`, and a
  // canvas resized or redrawn in print was captured unpainted or measured
  // against the print layout; a scaled live canvas printed differently
  // from one PDF viewer to the next. So while on screen a print-only
  // canvas holds a copy of the chart (`takeScreenshot`, a canvas: nothing
  // to decode), refreshed every few seconds and after a theme change, not
  // while the tab is hidden or printing. At print start nothing is called
  // on the chart: the box takes the chart's screen size in px and the
  // scale that fits it to the print box (`--print-scale`); CSS shows the
  // copy at the scaled size, a plain image, and scales the wrapper of the
  // readout, the pane labels and the order tags over it. `autoSize` is
  // off meanwhile, without a resize, so a frame that runs (a headless PDF)
  // never resizes the chart to the print layout. The same signals as the
  // print palette: `beforeprint` and the print media query.
  const shotRef = useRef<HTMLCanvasElement | null>(null);
  const printingRef = useRef(false);
  const refreshShot = useRef<() => void>(() => undefined);
  useEffect(() => {
    const x = h.current;
    const wrap = el.current?.parentElement ?? null;
    const box = wrap?.parentElement ?? null;
    if (x === null || wrap === null || box === null) return;
    const shot = document.createElement('canvas');
    shot.className = styles.printShot ?? '';
    shot.setAttribute('aria-hidden', 'true');
    box.appendChild(shot);
    shotRef.current = shot;
    let last = 0;
    const refresh = () => {
      if (printingRef.current || document.hidden) return;
      const now = Date.now();
      if (now - last < 1000) return;
      last = now;
      const copy: unknown = x.chart.takeScreenshot();
      const ctx = shot.getContext('2d');
      if (
        !(copy instanceof HTMLCanvasElement) ||
        ctx === null ||
        typeof ctx.drawImage !== 'function'
      )
        return;
      shot.width = copy.width;
      shot.height = copy.height;
      ctx.drawImage(copy, 0, 0);
      shot.dataset['drawn'] = document.documentElement.dataset['theme'] ?? 'dark';
    };
    refreshShot.current = refresh;
    const first = setTimeout(refresh, 500);
    const every = setInterval(refresh, SHOT_INTERVAL_MS);
    const media = typeof matchMedia === 'function' ? matchMedia('print') : null;
    const start = () => {
      if (printingRef.current) return;
      printingRef.current = true;
      x.chart.applyOptions({ autoSize: false });
      const w = wrap.clientWidth;
      const ht = wrap.clientHeight;
      box.style.setProperty('--print-w', `${String(w)}px`);
      box.style.setProperty('--print-h', `${String(ht)}px`);
      box.style.setProperty('--print-scale', String(printScale(w, ht)));
    };
    const end = () => {
      if (!printingRef.current || media?.matches === true) return;
      printingRef.current = false;
      for (const v of ['--print-w', '--print-h', '--print-scale']) box.style.removeProperty(v);
      x.chart.applyOptions({ autoSize: true });
    };
    const change = () => {
      if (media?.matches === true) start();
      else end();
    };
    window.addEventListener('beforeprint', start);
    window.addEventListener('afterprint', end);
    media?.addEventListener('change', change);
    if (media?.matches === true) start();
    return () => {
      clearTimeout(first);
      clearInterval(every);
      window.removeEventListener('beforeprint', start);
      window.removeEventListener('afterprint', end);
      media?.removeEventListener('change', change);
      shot.remove();
      shotRef.current = null;
      refreshShot.current = () => undefined;
    };
  }, []);

  // Colours, once per theme. A layout effect, and a forced paint at the
  // end: the chart otherwise paints on the next animation frame, and a
  // print (which turns the theme light on `beforeprint`) is captured
  // before one runs.
  useLayoutEffect(() => {
    const x = h.current;
    if (x === null) return;
    applyPalette(x, palette);
    // Which palette the canvas holds: print (never redrawn) inverts a dark
    // one (CandleChart.module.css).
    // The print copy follows the new colours (throttled).
    refreshShot.current();
    // Histogram bar colours come with the data: push it again.
    pushed.current = null;
    // `takeScreenshot` draws what is pending at once (with `autoSize`,
    // `resize(.., true)` is ignored); the copy it returns is dropped.
    x.chart.takeScreenshot();
  }, [palette, theme]);

  // Overlays: shown and hidden in place; the oscillator panes come and go.
  useEffect(() => {
    const x = h.current;
    if (x === null) return;
    const p = palette;
    x.candles.applyOptions({ visible: kind === 'candles' });
    x.closeLine.applyOptions({ visible: kind === 'line' });
    x.volume.applyOptions({ visible: on.has('vol') });
    x.vwap.applyOptions({ visible: on.has('vwap') });
    x.ema20.applyOptions({ visible: on.has('ema20') });
    x.ema50.applyOptions({ visible: on.has('ema50') });
    for (const s of [x.bbUpper, x.bbLower, x.bbMid]) s.applyOptions({ visible: on.has('bb') });
    const macdFmt = macdFormat(null);
    // A new MACD pane makes its tick labels again on the next draw.
    if (x.macd === null) macdKey.current = null;
    const osc = (color: string, pane: number, priceFormat: typeof RSI_FORMAT) => {
      const s = x.chart.addSeries(
        LineSeries,
        {
          color,
          lineWidth: 1,
          priceLineVisible: false,
          lastValueVisible: true,
          crosshairMarkerVisible: false,
          priceFormat,
        },
        pane,
      );
      s.priceScale().applyOptions({ scaleMargins: PANE_MARGINS });
      return s;
    };
    if (on.has('rsi') && x.rsi === null) {
      const line = osc(p.accent, x.chart.panes().length, RSI_FORMAT);
      // Price lines take no part in autoscale: keep 30 to 70 in range, so
      // the level tags (the RSI axis's only scale) always stand in the pane.
      line.applyOptions({
        autoscaleInfoProvider: (base: () => AutoscaleInfo | null) =>
          rangeWithLevels(base(), RSI_LEVELS),
      });
      const level = (price: number) =>
        line.createPriceLine({
          price,
          color: p.band,
          lineStyle: LineStyle.Dashed,
          lineWidth: 1,
          axisLabelVisible: true,
          title: '',
        });
      x.rsi = { line, levels: RSI_LEVELS.map(level) };
    } else if (!on.has('rsi') && x.rsi !== null) {
      x.chart.removeSeries(x.rsi.line);
      x.rsi = null;
    }
    if (on.has('macd') && x.macd === null) {
      const pane = x.chart.panes().length;
      const hist = x.chart.addSeries(
        HistogramSeries,
        { priceLineVisible: false, lastValueVisible: false, priceFormat: macdFmt },
        pane,
      );
      x.macd = {
        hist,
        macd: osc(p.emaSlow, pane, macdFmt),
        signal: osc(p.emaFast, pane, macdFmt),
      };
    } else if (!on.has('macd') && x.macd !== null) {
      for (const s of [x.macd.hist, x.macd.macd, x.macd.signal]) x.chart.removeSeries(s);
      x.macd = null;
    }
    // A pane left with no series goes too.
    const panes = x.chart.panes();
    for (let i = panes.length - 1; i > 0; i--) {
      if (panes[i]?.getSeries().length === 0) x.chart.removePane(i);
    }
    sizePanes(x.chart, el.current?.clientHeight ?? 0);
    // eslint-disable-next-line react-hooks/exhaustive-deps -- the palette is read, not watched
  }, [on, kind]);

  // The pane heights follow the chart's own height.
  useEffect(() => {
    const node = el.current;
    if (node === null || typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver(() => {
      const x = h.current;
      if (x !== null) sizePanes(x.chart, node.clientHeight);
      // New pane heights move the MACD axis too.
      scheduleMacdTicks(h, macdKey, macdFrame);
    });
    ro.observe(node);
    return () => {
      ro.disconnect();
    };
  }, []);

  // Data: the last bar updated per trade; everything set again only when needed.
  useEffect(() => {
    const x = h.current;
    if (x === null) return;
    const p = palette;
    const panes = `${x.rsi === null ? '' : 'r'}${x.macd === null ? '' : 'm'}`;
    const now: Pushed = { tf, shape, first: g[0]?.time, n: g.length, panes, runFrom };
    // Before the data: the range change it causes reads it.
    barCount.current = g.length;
    const was = pushed.current;
    pushed.current = now;
    // The MACD value tags move with the data: its tick labels follow, once drawn.
    scheduleMacdTicks(h, macdKey, macdFrame);
    // The last price's pill: the newest bar's close, in its colour (the line's accent in line mode).
    const newest = g.at(-1);
    const [candlePill, linePill] = x.lastPills;
    candlePill.applyOptions({
      price: newest?.close ?? 0,
      axisLabelVisible: newest !== undefined,
      color: newest === undefined || newest.close >= newest.open ? p.buy : p.sell,
    });
    linePill.applyOptions({
      price: newest?.close ?? 0,
      axisLabelVisible: newest !== undefined,
      color: p.accent,
    });
    const bar = (b: BarGeometry) => ({
      time: ts(b.time),
      open: b.open,
      high: b.high,
      low: b.low,
      close: b.close,
    });
    const vol = (b: BarGeometry) => ({
      time: ts(b.time),
      value: b.volume,
      color: b.close >= b.open ? p.buyDepth : p.sellDepth,
    });
    const lineSeries: [LineApi, Line][] = [
      [x.vwap, lines.vwap],
      [x.ema20, lines.ema20],
      [x.ema50, lines.ema50],
      [x.bbUpper, lines.bb.upper],
      [x.bbLower, lines.bb.lower],
      [x.bbMid, lines.bb.mid],
    ];
    if (x.rsi !== null) lineSeries.push([x.rsi.line, lines.rsi]);
    if (x.macd !== null) {
      lineSeries.push([x.macd.macd, lines.macd.macd], [x.macd.signal, lines.macd.signal]);
    }
    if (!onlyLastBar(was, now)) {
      x.candles.setData(g.map(bar));
      x.closeLine.setData(g.map((b) => ({ time: ts(b.time), value: b.close })));
      x.volume.setData(g.map(vol));
      for (const [s, l] of lineSeries) s.setData(linePoints(g, l));
      x.macd?.hist.setData(
        linePoints(g, lines.macd.histogram).map((q) => ({
          ...q,
          color: q.value >= 0 ? p.buyDepth : p.sellDepth,
        })),
      );
      fitBars(x, tf, g.length, lastFit);
      return;
    }
    // The bar that was last (it may have changed since), then a new one.
    for (let i = Math.max(0, was.n - 1); i < now.n; i++) {
      const b = g[i];
      if (b === undefined) continue;
      x.candles.update(bar(b));
      x.closeLine.update({ time: ts(b.time), value: b.close });
      x.volume.update(vol(b));
      for (const [s, l] of lineSeries) {
        const v = l[i];
        if (v !== null && v !== undefined) s.update({ time: ts(b.time), value: v });
      }
      const m = lines.macd.histogram[i];
      if (x.macd !== null && m !== null && m !== undefined) {
        x.macd.hist.update({
          time: ts(b.time),
          value: m,
          color: m >= 0 ? p.buyDepth : p.sellDepth,
        });
      }
    }
    fitBars(x, tf, g.length, lastFit);
  }, [g, lines, tf, shape, runFrom, on, palette]);

  // Your open orders and triggers (stops, TP/SL) as price lines.
  useEffect(() => {
    const x = h.current;
    if (x === null) return;
    const i = instrument;
    const made: IPriceLine[] = [];
    for (const o of chartOrders(orders, store, i)) {
      made.push(
        x.candles.createPriceLine({
          price: priceGeometry(o.price, scale),
          color:
            o.tone === 'buy' ? palette.buy : o.tone === 'sell' ? palette.sell : palette.secondary,
          // By the stroke, not the color alone: an order dashed, a trigger solid.
          lineStyle: o.trigger === null ? LineStyle.Dashed : LineStyle.Solid,
          ...(o.tone === 'neutral'
            ? { axisLabelColor: palette.hover, axisLabelTextColor: palette.primary }
            : {}),
          lineWidth: 1,
          axisLabelVisible: true,
          // The label is HTML (outlined, with its cancel ×): see the tags below.
          title: '',
        }),
      );
    }
    return () => {
      // On unmount the chart is gone already (its cleanup runs first): nothing to remove.
      if (h.current === null) return;
      for (const l of made) x.candles.removePriceLine(l);
    };
  }, [instrument, scale, orders, store, ordersVersion, triggersVersion, palette]);

  // The position at its fill-derived average (`positionLine`): the line
  // and its price on the axis; its label is in the legend (QA 48), so no
  // title is drawn on the canvas over the newest candles.
  useEffect(() => {
    const x = h.current;
    if (x === null) return;
    const p = positionLine(orders, store, instrument);
    if (p === null) return;
    const line = x.candles.createPriceLine({
      price: exactGeometry(p.avg),
      color: palette.secondary,
      lineStyle: LineStyle.Dotted,
      lineWidth: 1,
      axisLabelVisible: true,
      title: '',
    });
    return () => {
      if (h.current === null) return;
      x.candles.removePriceLine(line);
    };
  }, [instrument, orders, eventsVersion, positionsVersion, sessionVersion, palette, store]);

  // Your fills as markers, in the bar of the timeframe that holds them.
  const first = g[0]?.time;
  const count = g.length;
  useEffect(() => {
    const x = h.current;
    if (x === null) return;
    const times = new Set(g.map((b) => b.time));
    x.markers.setMarkers(
      fillMarkers(orders.account.runFills(instrument.id), tf, times, instrument.lot, palette),
    );
    // Not on every trade: only when a bar is added or the first one goes.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [instrument, orders, eventsVersion, tf, first, count, palette]);

  // The order lines' cancel buttons: HTML over the canvas, placed at each
  // line's y, re-read on a short timer (the price scale moves). A line out
  // of the main pane's range (the range is the candles') has its tag at
  // the pane's edge, with an arrow to where its price is.
  const [tags, setTags] = useState<readonly PlacedOrder[]>([]);
  // Where the oscillator panes start and how wide the price scale is (the
  // in-pane legends and the × inside each order line's label).
  const [frame, setFrame] = useState<{
    rsi: number | null;
    macd: number | null;
    axis: number;
    /** The price pane's height (the scroll to real time button stands at its bottom). */
    main: number;
  }>({
    rsi: null,
    macd: null,
    axis: 0,
    main: 0,
  });
  useEffect(() => {
    const x = h.current;
    if (x === null) return;
    const i = instrument;
    const place = () => {
      const out: PlacedOrder[] = [];
      // The legend's box (QA 56): a tag never stands over its lines.
      const lg = legend.current;
      const floor =
        lg === null
          ? 0
          : tagFloor(
              { bottom: lg.offsetTop + lg.offsetHeight, right: lg.offsetLeft + lg.offsetWidth },
              el.current?.clientWidth ?? 0,
              x.chart.priceScale('right').width(),
              i !== undefined && namesLeg(orders.account, i) ? LEG_TAG_ROOM_PX : ORDER_TAG_ROOM_PX,
            );
      for (const o of chartOrders(orders, store, i)) {
        const at = x.candles.priceToCoordinate(priceGeometry(o.price, scale));
        const height = x.chart.panes().at(0)?.getHeight() ?? 0;
        if (at === null || height <= 0) continue;
        const { y, edge } = orderTagSpot(at, height, floor);
        const arrow = edge === 'above' ? '↑ ' : edge === 'below' ? '↓ ' : '';
        out.push({ ...o, y, edge, text: `${arrow}${o.text}` });
      }
      // Stacked: two tags never overlap (two orders beyond the same edge,
      // or two near prices).
      const ys = stackTags(
        out.map((t) => t.y),
        x.chart.panes().at(0)?.getHeight() ?? 0,
        ORDER_TAG_PX,
        floor,
      );
      out.forEach((t, n) => {
        t.y = ys[n] ?? t.y;
      });
      setTags((prev) =>
        prev.length === out.length &&
        prev.every((t, n) => {
          const o = out.at(n);
          return (
            o !== undefined &&
            t.key === o.key &&
            t.text === o.text &&
            t.edge === o.edge &&
            Math.abs(t.y - o.y) < 0.5
          );
        })
          ? prev
          : out,
      );
    };
    const measure = () => {
      const panes = x.chart.panes();
      const top = (k: number | undefined): number | null => {
        if (k === undefined || k < 0) return null;
        let y = 0;
        for (let n = 0; n < k; n++) y += (panes[n]?.getHeight() ?? 0) + 1;
        return y;
      };
      const next = {
        rsi: x.rsi === null ? null : top(x.rsi.line.getPane().paneIndex()),
        macd: x.macd === null ? null : top(x.macd.macd.getPane().paneIndex()),
        axis: x.chart.priceScale('right').width(),
        main: panes.at(0)?.getHeight() ?? 0,
      };
      setFrame((f) =>
        f.rsi === next.rsi && f.macd === next.macd && f.axis === next.axis && f.main === next.main
          ? f
          : next,
      );
    };
    place();
    measure();
    const handle = setInterval(() => {
      place();
      measure();
    }, 300);
    return () => {
      clearInterval(handle);
    };
  }, [instrument, scale, orders, store, ordersVersion, triggersVersion, legend]);
  return (
    <>
      <div ref={el} className={styles.canvas} />
      <a
        className={styles.attribution}
        href="https://www.tradingview.com/"
        target="_blank"
        rel="noreferrer"
        title="Charts by TradingView Lightweight Charts"
      >
        Charts by TradingView
      </a>
      {frame.rsi !== null && on.has('rsi') && (
        <span
          className={`${ui.num} ${styles.paneLegend}`}
          data-chart-figures=""
          style={{ top: `${String(frame.rsi + 3)}px` }}
        >
          RSI 14{' '}
          <span className={ui.secondary} data-figure="">
            {studyText(lines.rsi[at], 1, 15, at)}
          </span>
        </span>
      )}
      {frame.macd !== null && on.has('macd') && (
        <span
          className={`${ui.num} ${styles.paneLegend}`}
          data-chart-figures=""
          style={{ top: `${String(frame.macd + 3)}px` }}
        >
          MACD 12 26 9{' '}
          <span style={{ color: 'var(--chart-ema-slow)' }} data-figure="">
            {studyText(lines.macd.macd[at], 2, 26, at)}
          </span>{' '}
          <span style={{ color: 'var(--chart-ema-fast)' }} data-figure="">
            {studyText(lines.macd.signal[at], 2, 34, at)}
          </span>{' '}
          <span className={ui.secondary} data-figure="">
            {studyText(lines.macd.histogram[at], 2, 34, at)}
          </span>
        </span>
      )}
      {away && (
        // Scrolled back: the newest bar is out of view (QA 49).
        <button
          type="button"
          className={styles.realtime}
          aria-label="Scroll to real time"
          title="Scroll to real time: the newest bar"
          style={{
            top: `${String(Math.max(4, frame.main - REALTIME_BUTTON_PX - 8))}px`,
            right: `${String(frame.axis + 8)}px`,
          }}
          onClick={() => {
            // At once, not animated: the library's animation stopped part
            // way while trades updated the newest bar.
            const ts = h.current?.chart.timeScale();
            ts?.scrollToPosition(ts.options().rightOffset, false);
          }}
        >
          <Icon name="chevron-down" />
        </button>
      )}
      {tags.map((t) => {
        // Disabled as the Open orders Cancel is: no open session, a cancel
        // already sent, or the order over.
        const trigger = t.trigger;
        const pending =
          trigger === null
            ? orders.pendingRequest('cancelOrder', t.id) !== undefined
            : orders.cancelTriggerPending(trigger.clOrdId);
        const ended = trigger === null && orders.orderEnded(t.id);
        const open = orders.account.sessionState() === 'open';
        // A trigger is cancelled only from the session that placed it.
        const other = trigger !== null && trigger.session !== orders.account.currentSession();
        const label = ended ? 'Ended' : pending ? `Cancelling ${t.label.slice(7)}` : t.label;
        // The order line's label, outlined as the frames draw it, the cancel × inside on its right.
        return (
          <span
            key={t.key}
            className={styles.orderTag}
            data-side={t.tone}
            data-edge={t.edge ?? undefined}
            title={
              t.edge === null
                ? undefined
                : `The ${trigger === null ? 'order' : 'trigger'}'s price is ${t.edge} the chart's range: its line is not in view`
            }
            style={{
              top: `${String(t.y - 10)}px`,
              right: `${String(frame.axis + 4)}px`,
              // Never past the plot's left edge: the price ellipsizes, the × stays.
              maxWidth: `calc(100% - ${String(frame.axis + 8)}px)`,
            }}
          >
            {t.parts === null ? (
              <span className={ui.num}>{t.text}</span>
            ) : (
              <span className={ui.num}>
                {t.edge === 'above' ? '↑ ' : t.edge === 'below' ? '↓ ' : ''}
                {t.parts.what} <span className={styles.tagLeg}>{t.parts.leg}</span>
                {/* On a phone, out of view the leg gives way; in view, the
                    price, which the axis shows at the line. */}
                <span className={styles.tagLegShort}>
                  {t.parts.leg.replace('long', 'L').replace('short', 'S')}
                </span>
                <span className={styles.tagAt}> {t.parts.at}</span>
              </span>
            )}
            <button
              type="button"
              className={styles.cancelTag}
              aria-label={label}
              title={
                !open
                  ? 'Open the order session to cancel'
                  : other
                    ? `Placed by session ${String(trigger.session)}: cancel it there`
                    : label
              }
              disabled={!open || pending || ended || other}
              data-state={pending ? 'cancelling' : undefined}
              onClick={() => {
                if (trigger === null) orders.cancel(t.id);
                else orders.cancelTrigger(trigger.clOrdId);
              }}
            >
              {pending ? '…' : '×'}
            </button>
          </span>
        );
      })}
    </>
  );
}

/**
 * An indicator's value at bar `at` (from 0), or what it waits for: a thin
 * instrument forms bars only when it trades, so "needs 20 bars" says why
 * the value is empty (`need` bars of this timeframe for a first value).
 */
export function studyText(
  v: number | null | undefined,
  d: number,
  need: number,
  at: number,
): string {
  // Grouped, as the OHLC readout and the price axis.
  if (v !== null && v !== undefined && Number.isFinite(v))
    return groupThousands(formatGeometry(v, d));
  const have = at + 1;
  return have >= need ? '—' : `needs ${String(need)} bars (${String(have)})`;
}

/**
 * A bar's change from the bar before (from its own open for the first
 * bar), as the readout shows it after the close: `+1.25 (+0.13%)`. On a
 * narrow chart it is the line's only figure besides the close.
 */
export function changeText(close: Ticks, base: Ticks, tick: PublishedDecimal): string {
  const diff = close - base;
  const abs = (diff < 0n ? -diff : diff) as Ticks;
  const sign = diff > 0n ? '+' : diff < 0n ? '−' : '';
  const pct = ratioOf(abs, base, 100n, 2);
  return `${sign}${showPrice(abs, tick)} (${sign}${pct === null ? '—' : formatExact(pct, 2)}%)`;
}

/** An open order or trigger as the chart draws it: its line's price and its tag. */
interface ChartOrder {
  readonly key: string;
  readonly id: bigint;
  /** Its colors: an order's by its side; a take profit buy, a stop loss sell, a stop neutral. */
  readonly tone: 'buy' | 'sell' | 'neutral';
  readonly price: Ticks;
  /** The cancel button's name. */
  readonly label: string;
  /** The tag: "LMT BUY 5 @ 990.00", "SL SELL 1 close long @ 990.00". */
  readonly text: string;
  /** The tag's parts on a hedged account, whose leg makes it long for a phone (QA N146). */
  readonly parts: { readonly what: string; readonly leg: string; readonly at: string } | null;
  /** What cancels it when it is a trigger; `null` for an order. */
  readonly trigger: { readonly clOrdId: bigint; readonly session: number } | null;
}

/** A `ChartOrder` whose tag has its place in the price pane. */
interface PlacedOrder extends ChartOrder {
  y: number;
  readonly edge: OrderTagEdge;
}

/** A tag's text: what it is, the leg it opens or closes when it names one, and its price. */
function tagText(
  what: string,
  side: OrderSide,
  leg: PositionSide | undefined,
  price: string,
): Pick<ChartOrder, 'text' | 'parts'> {
  if (leg === undefined) return { text: `${what} @ ${price}`, parts: null };
  const does = legText(side, leg);
  return {
    text: `${what} ${does} @ ${price}`,
    parts: { what, leg: does, at: `@ ${price}` },
  };
}

/** The open orders and triggers on `i`, a trigger at its level. */
export function chartOrders(orders: OrdersClient, store: MarketStore, i: Instrument): ChartOrder[] {
  const out: ChartOrder[] = [];
  for (const o of orders.account.openOrders()) {
    if (o.instrument !== i.id || typeof o.side !== 'string') continue;
    const qty = showQuantity(o.leaves, i.lot);
    const price = showPrice(o.price, i.tick);
    const leg = o.positionSide;
    out.push({
      key: `o${o.orderId.toString()}`,
      id: o.orderId,
      tone: o.side,
      price: o.price,
      label: `Cancel ${o.side} ${qty}${leg === undefined ? '' : ` ${legText(o.side, leg)}`} @ ${price}`,
      ...tagText(`LMT ${o.side.toUpperCase()} ${qty}`, o.side, leg, price),
      trigger: null,
    });
  }
  for (const t of orders.account.openTriggers()) {
    if (t.instrument !== i.id || typeof t.side !== 'string') continue;
    const kind = triggerShort(t);
    out.push({
      key: `t${t.triggerId.toString()}`,
      id: t.triggerId,
      tone: kind === 'TP' ? 'buy' : kind === 'SL' ? 'sell' : 'neutral',
      price: t.level,
      label: cancelName(store, t),
      ...tagText(
        `${kind} ${t.side.toUpperCase()} ${showQuantity(t.qty, i.lot)}`,
        t.side,
        t.positionSide,
        showPrice(t.level, i.tick),
      ),
      trigger: { clOrdId: t.clOrdId, session: t.session },
    });
  }
  return out;
}

/** Where an order's price is against the price pane's range: in it (`null`), above or below. */
export type OrderTagEdge = 'above' | 'below' | null;

/** An order tag's height (CandleChart.module.css `.orderTag`): its top is `y - 10`. */
const ORDER_TAG_PX = 20;
/**
 * The width an order tag takes left of the price axis: a long one,
 * "↑ LMT SELL 1,000 @ 1,015.00 ×" in 11 px figures, and its margins.
 */
export const ORDER_TAG_ROOM_PX = 220;
/** The same with the leg: "↑ LMT SELL 1,000 close short @ 1,015.00 ×". */
const LEG_TAG_ROOM_PX = 300;

/**
 * The y under which the order tags stand (QA 56): the legend's bottom when
 * the legend reaches into the tags' column (right of `width` less the
 * price axis and a tag's room), else 0 (no floor: a wide chart's tags
 * stand beside the legend, on their lines). `legend` is its box in the
 * chart's coordinates, `null` when not laid out.
 */
export function tagFloor(
  legend: { readonly bottom: number; readonly right: number } | null,
  width: number,
  axis: number,
  room = ORDER_TAG_ROOM_PX,
): number {
  if (legend === null || legend.bottom <= 0 || width <= 0) return 0;
  return legend.right > width - axis - room ? legend.bottom + 2 : 0;
}

/** The scroll to real time button's size (CandleChart.module.css `.realtime`). */
const REALTIME_BUTTON_PX = 24;

/**
 * True when the newest of `n` bars is out of the visible logical range
 * (the chart scrolled back): the scroll to real time button shows.
 */
export function lastBarOutOfView(
  range: { readonly from: number; readonly to: number } | null,
  n: number,
): boolean {
  return range !== null && n > 0 && range.to < n - 1;
}

/**
 * The tags' centres (`ys`, in any order) moved apart so none overlaps
 * another: each at least `px` below the one above it, none above `top`
 * (the legend's bottom, QA 56), and pushed back up from the pane's bottom
 * edge (`height`) when the stack runs past it.
 */
export function stackTags(
  ys: readonly number[],
  height: number,
  px = ORDER_TAG_PX,
  top = 0,
): number[] {
  const order = ys.map((y, n) => ({ y, n })).sort((a, b) => a.y - b.y || a.n - b.n);
  const placed: number[] = [];
  // Under `top` (the legend's bottom, `tagFloor`): the first tag whole below it.
  let prev = top > 0 ? top + px / 2 + 2 - px : -Infinity;
  for (const o of order) {
    prev = Math.max(o.y, prev + px);
    placed.push(prev);
  }
  if (height > 0) {
    let lowest = height - px / 2 - 2;
    for (let k = placed.length - 1; k >= 0; k--) {
      const y = Math.min(placed[k] ?? lowest, lowest);
      placed[k] = y;
      lowest = y - px;
    }
  }
  const out: number[] = Array.from(ys);
  order.forEach((o, k) => {
    out[o.n] = placed[k] ?? o.y;
  });
  return out;
}

/**
 * Where an order line's tag stands in a price pane `height` px tall: on
 * its line (`at`, the price's y), or, when the price is out of the pane's
 * range, whole at the edge it is beyond, 2 px in; above the range, under
 * `top` (the legend's bottom, `tagFloor`) rather than over the legend.
 */
export function orderTagSpot(
  at: number,
  height: number,
  top = 0,
): { y: number; edge: OrderTagEdge } {
  const inset = ORDER_TAG_PX / 2 + 2;
  if (at < 0) return { y: top + inset, edge: 'above' };
  if (at > height) return { y: height - inset, edge: 'below' };
  return { y: at, edge: null };
}

export { TIME_LABEL_ROOM_PX };

/** Each oscillator pane's height (RSI, MACD), as the design draws them. */
export const OSCILLATOR_PANE_PX = 110;
/** The time axis under the panes: not part of any pane's height. */
const TIME_AXIS_PX = 28;
/**
 * The price pane's least height while the window has it (QA 60): at 160
 * px (768 x 757) the legend and an order tag left only the volume and a
 * few candles; the oscillators give way first, down to their floor.
 */
export const MAIN_PANE_MIN_PX = 240;
/** A chart narrower than this (px) has its legend on one line (QA 60). */
export const TIGHT_LEGEND_WIDTH_PX = 600;

/**
 * True when the legend goes on one line (QA 60): the chart is narrower
 * than `TIGHT_LEGEND_WIDTH_PX`, or its price pane (`paneHeights` of the
 * canvas with `oscillators` panes) is shorter than `MAIN_PANE_MIN_PX`.
 */
export function tightLegend(width: number, height: number, oscillators: number): boolean {
  if (width <= 0 || height <= 0) return false;
  const main = paneHeights(height, oscillators)[0] ?? 0;
  return width < TIGHT_LEGEND_WIDTH_PX || main < MAIN_PANE_MIN_PX;
}

/** The chart box's size in px, kept as it resizes (0 by 0 until laid out). */
function useBoxSize(box: RefObject<HTMLElement | null>): { width: number; height: number } {
  const [size, setSize] = useState({ width: 0, height: 0 });
  useEffect(() => {
    const el = box.current;
    if (el === null || typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver(() => {
      const width = el.clientWidth;
      const height = el.clientHeight;
      setSize((s) => (s.width === width && s.height === height ? s : { width, height }));
    });
    ro.observe(el);
    return () => {
      ro.disconnect();
    };
  }, [box]);
  return size;
}

/** The indicators drawn in panes of their own under the price pane, in pane order. */
export type Oscillator = 'rsi' | 'macd';
export const OSCILLATORS: readonly Oscillator[] = ['rsi', 'macd'];
const OSCILLATOR_LABEL: Readonly<Record<Oscillator, string>> = {
  rsi: 'RSI 14',
  macd: 'MACD 12 26 9',
};

/** Which oscillator panes the chart draws and which it folds (QA 69). */
export interface PaneFold {
  /** Drawn in panes, in pane order. */
  readonly paned: readonly Oscillator[];
  /** On, but folded into a chip: there is no room for their panes. */
  readonly folded: readonly Oscillator[];
  /** One pane is drawn only because the user expanded it: past the room, the price pane gives way. */
  readonly forced: Oscillator | null;
}

/**
 * The oscillator panes that fit a canvas `total` px tall: each needs
 * `OSCILLATOR_MIN_PX` and the price pane keeps `MAIN_PANE_MIN_PX`; the
 * ones that do not fit are folded (shown as chips) rather than squashed.
 * `unfolded`, the one the user expanded, is drawn first, even past the
 * room. A canvas not laid out yet (0) folds nothing.
 */
export function foldPanes(
  total: number,
  wanted: readonly Oscillator[],
  unfolded: Oscillator | null,
): PaneFold {
  if (total <= 0) return { paned: wanted, folded: [], forced: null };
  const room = Math.max(0, total - TIME_AXIS_PX);
  const fit = Math.max(0, Math.floor((room - MAIN_PANE_MIN_PX) / OSCILLATOR_MIN_PX));
  const pick = unfolded !== null && wanted.includes(unfolded) ? unfolded : null;
  const order = pick === null ? wanted : [pick, ...wanted.filter((o) => o !== pick)];
  const n = Math.min(wanted.length, Math.max(fit, pick === null ? 0 : 1));
  const keep = new Set(order.slice(0, n));
  return {
    paned: wanted.filter((o) => keep.has(o)),
    folded: wanted.filter((o) => !keep.has(o)),
    forced: n > fit ? pick : null,
  };
}

/** Whether a fold has chips to show: a folded pane, or one shown past the room. */
function hasChips(fold: PaneFold): boolean {
  return fold.folded.length > 0 || fold.forced !== null;
}

/** The height of the strip of folded pane chips under the chart (px). */
export const FOLDED_STRIP_PX = 26;

/**
 * The panes of a chart box `total` px tall that holds the canvas and, when
 * a pane is folded, the strip of chips under it (QA r14): the canvas gives
 * the strip its height, and the panes are folded again in what is left.
 * A shorter canvas folds at least as much, so the strip never goes away
 * because it came. `canvas` is the canvas's height.
 */
export function foldWithStrip(
  total: number,
  wanted: readonly Oscillator[],
  unfolded: Oscillator | null,
): { fold: PaneFold; canvas: number } {
  const all = foldPanes(total, wanted, unfolded);
  if (!hasChips(all)) return { fold: all, canvas: total };
  const canvas = Math.max(1, total - FOLDED_STRIP_PX);
  return { fold: foldPanes(canvas, wanted, unfolded), canvas };
}

/**
 * The folded indicator panes (QA 69): a chip each, which shows its pane
 * (the price pane gives way if it must); a pane shown past the room has a
 * chip that folds it again. In a strip of their own under the chart, over
 * no candle or volume bar (QA r14).
 */
function FoldedPanes({
  fold,
  onExpand,
  onFold,
}: {
  fold: PaneFold;
  onExpand: (o: Oscillator) => void;
  onFold: () => void;
}) {
  return (
    <div className={styles.foldedPanes} role="group" aria-label="folded indicator panes">
      {fold.folded.map((o) => (
        <button
          key={o}
          type="button"
          className={styles.foldedChip}
          aria-expanded={false}
          aria-label={`show the ${OSCILLATOR_LABEL[o]} pane`}
          title={`${OSCILLATOR_LABEL[o]}: folded, the chart is too short for its pane; click to show it`}
          onClick={() => {
            onExpand(o);
          }}
        >
          {OSCILLATOR_LABEL[o]}
          <Icon name="chevron-down" size={12} />
        </button>
      ))}
      {fold.forced !== null && (
        <button
          type="button"
          className={styles.foldedChip}
          aria-expanded={true}
          aria-label={`fold the ${OSCILLATOR_LABEL[fold.forced]} pane`}
          title={`Fold ${OSCILLATOR_LABEL[fold.forced]}: the price pane takes its room back`}
          onClick={onFold}
        >
          {OSCILLATOR_LABEL[fold.forced]}
          <Icon name="chevron-down" size={12} />
        </button>
      )}
    </div>
  );
}

/**
 * Explicit pane heights: each oscillator `OSCILLATOR_PANE_PX`, the price
 * pane the rest. Stretch factors are relative, so the heights always sum
 * to the space there is: when it is too short for the price pane's
 * `MAIN_PANE_MIN_PX` plus full oscillators, the price pane keeps its floor
 * (or all the space, if even that is short) and the oscillators share what
 * is left equally.
 */
/**
 * The chips of `group` that wrapped onto its hidden second line are out of
 * the tab order and the accessibility tree (`inert`); the Indicators menu
 * still has them. Rechecked whenever the group is resized.
 */
export function useClippedInert(group: { current: HTMLElement | null }): number {
  // How many chips are hidden: the toolbar offers them in a "+N" menu, so
  // none goes away without a trace.
  const [count, setCount] = useState(0);
  useEffect(() => {
    const el = group.current;
    if (el === null) return;
    const mark = () => {
      const first = el.firstElementChild;
      const top = first instanceof HTMLElement ? first.offsetTop : 0;
      let n = 0;
      for (const c of el.children) {
        if (!(c instanceof HTMLElement)) continue;
        const hidden = c.offsetTop > top;
        if (hidden) n += 1;
        c.toggleAttribute('inert', hidden);
        if (hidden) c.setAttribute('aria-hidden', 'true');
        else c.removeAttribute('aria-hidden');
      }
      setCount(n);
    };
    mark();
    if (typeof ResizeObserver === 'undefined') return;
    const o = new ResizeObserver(mark);
    o.observe(el);
    return () => {
      o.disconnect();
    };
  }, [group]);
  return count;
}

/**
 * The least height of an oscillator pane (px, QA 69): its legend and a
 * line readable. One that would get less is folded (`foldPanes`).
 */
export const OSCILLATOR_MIN_PX = 60;

export function paneHeights(total: number, oscillators: number): number[] {
  const room = Math.max(0, total - TIME_AXIS_PX);
  const full = room - oscillators * OSCILLATOR_PANE_PX;
  if (oscillators === 0 || full >= MAIN_PANE_MIN_PX) {
    return [
      oscillators === 0 ? room : full,
      ...Array.from({ length: oscillators }, () => OSCILLATOR_PANE_PX),
    ];
  }
  // The price pane keeps its floor while the room holds it with each
  // oscillator at its own small floor; shorter, the oscillators keep that
  // floor and the price pane takes the rest.
  const floor = Math.min(OSCILLATOR_MIN_PX, room / (oscillators + 1));
  const main = Math.min(MAIN_PANE_MIN_PX, room - oscillators * floor);
  const share = (room - main) / oscillators;
  return [main, ...Array.from({ length: oscillators }, () => share)];
}

function sizePanes(chart: IChartApi, total: number): void {
  const panes = chart.panes();
  const heights = paneHeights(total, panes.length - 1);
  panes.forEach((pane, n) => {
    // A zero factor is not a share: keep a sliver so the pane stays.
    pane.setStretchFactor(Math.max(1, heights.at(n) ?? OSCILLATOR_PANE_PX));
  });
}

/** Simulated time of the axis, `HH:MM:SS` UTC, from the chart's seconds. */
function formatSimClock(time: Time): string {
  if (typeof time !== 'number') return '';
  return formatSimTime(secondsToNs(time)).slice(11, 19);
}

/**
 * Your fills as chart markers: one per bar and side, an arrow with B or S
 * and the quantity filled on that side in that bar (many fills of one
 * order, or several orders, in one bar would otherwise stack one arrow
 * each). Bars not drawn (`times`) get none.
 */
export function fillMarkers(
  fills: readonly FillEvent[],
  tf: Timeframe,
  times: ReadonlySet<number>,
  lot: Instrument['lot'],
  colors: { readonly buy: string; readonly sell: string },
): SeriesMarker<Time>[] {
  const sums = new Map<string, { at: number; buy: boolean; qty: Lots }>();
  for (const f of fills) {
    const at = toSeconds(bucketOf(f.t, tf));
    if (!times.has(at)) continue;
    const buy = f.side === 'buy';
    const key = `${String(at)}:${buy ? 'b' : 's'}`;
    const s = sums.get(key);
    if (s === undefined) sums.set(key, { at, buy, qty: f.qty });
    else s.qty = (s.qty + f.qty) as Lots;
  }
  return [...sums.values()]
    .sort((a, b) => a.at - b.at || (a.buy ? 1 : 0) - (b.buy ? 1 : 0))
    .map(({ at, buy, qty }) => ({
      time: ts(at),
      position: buy ? 'belowBar' : 'aboveBar',
      shape: buy ? 'arrowUp' : 'arrowDown',
      color: buy ? colors.buy : colors.sell,
      text: `${buy ? 'B' : 'S'} ${showQuantity(qty, lot)}`,
    }));
}
