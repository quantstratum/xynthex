// The cumulative depth chart of the order book (XM8-02), on uPlot. Prices
// and quantities become numbers in `geometry.ts`; every label, the size
// axis and the hover readout included, is formatted by `units.ts` from the
// exact levels.
//
// The Depth tab's chart (`detail`, Figma 47:1837 and 47:1910): price marks
// on a 1, 2, 2.5 or 5 x 10^n step with the domain half a step wider each
// side (no label cut), the size axis on the right (the tooltip never covers
// it), a "mid" pill on the price axis, and a crosshair that snaps to the
// level under the pointer with its price and total in pills.

import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import uPlot from 'uplot';
import 'uplot/dist/uPlot.min.css';
import type { BookLevel } from '../../store/book';
import {
  compareDecimal,
  formatGeometry,
  formatQuantity,
  fromMid,
  groupThousands,
  publishedFromWire,
  showMidPrice,
  showPrice,
  showPriceAt,
  showUnderlyingSize,
  tickCount,
  type PublishedDecimal,
} from '../../units';
import {
  depthAt,
  depthData,
  depthMidX,
  depthSizeAxis,
  lotsGeometry,
  priceAxis,
  priceGeometry,
  scaleOf,
  sizeFactor,
  stepDecimals,
  type Scale,
} from './geometry';
import styles from './DepthChart.module.css';

function token(name: string, fallback: string): string {
  if (typeof getComputedStyle === 'undefined') return fallback;
  const v = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
  return v === '' ? fallback : v;
}

const ONE = publishedFromWire('1');
/**
 * uPlot's right side for an axis: its `Axis.Side` is a const enum of a
 * declaration file, which isolated modules cannot read, so the value is
 * written out (Right = 1).
 */
// eslint-disable-next-line @typescript-eslint/no-unsafe-enum-assignment
const RIGHT = 1 as uPlot.Axis.Side;

/** The size axis' width on the right, in px (the design's 38). */
const SIZE_AXIS_PX = 38;
/** The price axis' height under the plot, in px. */
const PRICE_AXIS_PX = 22;
/** A mono digit at the axis' 10 px, in px: for the labels' collisions. */
const DIGIT_PX = 6.1;

interface Latest {
  bids: readonly BookLevel[];
  asks: readonly BookLevel[];
  scale: Scale;
  lot: PublishedDecimal;
  /** Sizes are shown in the underlying: lots x lot x this. */
  factor: number;
}

/** Where the plot stands in the chart's box, and its price marks, in CSS px. */
interface Frame {
  readonly left: number;
  readonly top: number;
  readonly width: number;
  readonly height: number;
  readonly marks: readonly { readonly left: number; readonly text: string }[];
  readonly mid: number | null;
}

/** The level under the pointer: its step's corner, and where the pointer is, in CSS px. */
interface Hover {
  readonly x: number;
  readonly y: number;
  readonly px: number;
  readonly py: number;
  readonly value: number;
}

/**
 * Cumulative bids (left) and asks (right), given as running totals. With
 * `detail` (the Depth tab) it has both axes, the mid pill and the hover.
 */
export function DepthChart({
  bids,
  asks,
  tick,
  lot,
  version,
  detail = false,
  contractSize = ONE,
  unit = '',
}: {
  bids: readonly BookLevel[];
  asks: readonly BookLevel[];
  tick: PublishedDecimal;
  lot: PublishedDecimal;
  version: number;
  detail?: boolean;
  /** One contract in the underlying: the sizes are shown in `unit`. */
  contractSize?: PublishedDecimal;
  /** The underlying's symbol, after the hover's total. */
  unit?: string;
}) {
  const el = useRef<HTMLDivElement>(null);
  const plot = useRef<uPlot | null>(null);
  // The levels the uPlot callbacks read (set after each render).
  const latestRef = useRef<Latest | null>(null);
  // The axes of the data last set (the uPlot range and split callbacks read them).
  const axesRef = useRef<{
    price: ReturnType<typeof priceAxis>;
    size: ReturnType<typeof depthSizeAxis>;
  }>({ price: null, size: null });
  const [hover, setHover] = useState<Hover | null>(null);
  const [frame, setFrame] = useState<Frame | null>(null);

  useEffect(() => {
    latestRef.current = {
      bids,
      asks,
      scale: scaleOf(tick, lot),
      lot,
      factor: sizeFactor(contractSize),
    };
  });

  useEffect(() => {
    const host = el.current;
    if (host === null) return;
    try {
      if (document.createElement('canvas').getContext('2d') === null) return;
    } catch {
      return;
    }
    const buy = token('--buy-default', '#22c38e');
    const sell = token('--sell-default', '#f4516c');
    const muted = token('--text-muted', '#8a93a6');
    const grid = token(detail ? '--chart-grid' : '--border-subtle', '#2a3140');
    const num = token('--font-num', 'monospace');
    // Bids fall from left to right: each interval takes the point on its
    // right (the shallower level's total, the size bid at that price or
    // better); asks rise: each takes the point on its left. As `depthAt`.
    const bidPath = uPlot.paths.stepped?.({ align: -1 });
    const askPath = uPlot.paths.stepped?.({ align: 1 });
    // The size axis' marks, from `splits` to its `values` (same call).
    let marks: { at: number; lots: number }[] = [];
    let sizeStep = 1;
    const p = new uPlot(
      {
        width: host.clientWidth || 300,
        height: host.clientHeight || 74,
        legend: { show: false },
        // The hover's crosshair is drawn by the component (it snaps to the
        // level); uPlot only reports the pointer.
        cursor: detail
          ? { x: false, y: false, points: { show: false }, drag: { x: false, y: false } }
          : { show: false },
        scales: {
          x: {
            time: false,
            ...(detail
              ? {
                  range: (_u: uPlot, min: number, max: number): [number, number] => {
                    const d = axesRef.current.price?.domain;
                    return d === undefined ? [min, max] : [d[0], d[1]];
                  },
                }
              : {}),
          },
          y: {
            range: (_u, _min, max) => {
              const top = detail ? axesRef.current.size?.top : undefined;
              return [0, top ?? (max > 0 ? max : 1)];
            },
          },
        },
        axes: [
          detail
            ? {
                // Grid lines at the price marks; their labels are HTML
                // (kept inside, and giving way to the pills).
                size: PRICE_AXIS_PX,
                stroke: 'transparent',
                grid: { stroke: grid, width: 1 },
                ticks: { show: false },
                splits: () => (axesRef.current.price?.marks ?? []).map((m) => m.at),
                values: (_u, splits) => splits.map(() => ''),
              }
            : { show: false },
          detail
            ? {
                side: RIGHT,
                size: SIZE_AXIS_PX,
                stroke: muted,
                font: `10px ${num}`,
                grid: { stroke: grid, width: 1 },
                ticks: { show: false },
                splits: () => {
                  const s = latestRef.current?.scale;
                  const axis = axesRef.current.size;
                  if (s === undefined || axis === null) {
                    marks = [];
                    return [];
                  }
                  sizeStep = axis.step;
                  marks = axis.marks.map((at) => ({ at, lots: Math.round(at / s.lot) }));
                  return marks.map((m) => m.at);
                },
                values: () => {
                  const l = latestRef.current;
                  // Never throws inside uPlot: a mark past a safe integer has no label.
                  return marks.map((m) =>
                    l === null || !Number.isSafeInteger(m.lots)
                      ? ''
                      : l.factor === 1
                        ? groupThousands(formatGeometry(m.at, stepDecimals(sizeStep)))
                        : groupThousands(
                            formatGeometry(m.at * l.factor, stepDecimals(sizeStep * l.factor)),
                          ),
                  );
                },
              }
            : { show: false },
        ],
        hooks: {
          // The mid: a dashed line between the two curves.
          draw: [
            (u) => {
              const l = latestRef.current;
              const x = l === null ? null : depthMidX(l.bids, l.asks, l.scale);
              if (x !== null) {
                const at = Math.round(u.valToPos(x, 'x', true)) + 0.5;
                const { top, height } = u.bbox;
                const ctx = u.ctx;
                ctx.save();
                ctx.strokeStyle = muted;
                ctx.lineWidth = 1;
                ctx.setLineDash([3, 3]);
                ctx.beginPath();
                ctx.moveTo(at, top);
                ctx.lineTo(at, top + height);
                ctx.stroke();
                ctx.restore();
              }
              if (!detail || l === null) return;
              // Where the HTML labels and pills go, in CSS px.
              const r = uPlot.pxRatio;
              const axis = axesRef.current.price;
              const next: Frame = {
                left: u.bbox.left / r,
                top: u.bbox.top / r,
                width: u.bbox.width / r,
                height: u.bbox.height / r,
                marks: (axis?.marks ?? []).map((m) => ({
                  left: u.valToPos(m.at, 'x'),
                  text: showPriceAt(tickCount(m.ticks), tick, Math.max(1, axis?.decimals ?? 1)),
                })),
                mid: x === null ? null : u.valToPos(x, 'x'),
              };
              setFrame((f) => (JSON.stringify(f) === JSON.stringify(next) ? f : next));
            },
          ],
          ...(detail
            ? {
                setCursor: [
                  (u) => {
                    const left = u.cursor.left;
                    const top = u.cursor.top;
                    const l = latestRef.current;
                    if (left === undefined || left < 0 || top === undefined || l === null) {
                      setHover(null);
                      return;
                    }
                    const value = u.posToVal(left, 'x');
                    const at = depthAt(l.bids, l.asks, value, l.scale);
                    if (at === null) {
                      setHover(null);
                      return;
                    }
                    // Snapped to the step: the level's price and its total.
                    setHover({
                      x: u.valToPos(priceGeometry(at.level.price, l.scale), 'x'),
                      y: u.valToPos(lotsGeometry(at.level.qty, l.scale), 'y'),
                      px: left,
                      py: top,
                      value,
                    });
                  },
                ],
              }
            : {}),
        },
        series: [
          {},
          {
            stroke: buy,
            fill: token(detail ? '--buy-subtle' : '--buy-depth', '#22c38e38'),
            width: 1,
            ...(bidPath === undefined ? {} : { paths: bidPath }),
            points: { show: false },
          },
          {
            stroke: sell,
            fill: token(detail ? '--sell-subtle' : '--sell-depth', '#f4516c38'),
            width: 1,
            ...(askPath === undefined ? {} : { paths: askPath }),
            points: { show: false },
          },
        ],
      },
      [[], [], []],
      host,
    );
    plot.current = p;
    const ro =
      typeof ResizeObserver === 'undefined'
        ? null
        : new ResizeObserver(() => {
            p.setSize({ width: host.clientWidth, height: host.clientHeight });
          });
    ro?.observe(host);
    return () => {
      ro?.disconnect();
      plot.current = null;
      p.destroy();
    };
    // `tick` is read for the labels: a new instrument mounts a new chart.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [detail]);

  useEffect(() => {
    const s = scaleOf(tick, lot);
    const data = depthData(bids, asks, s);
    if (detail) {
      const xs = data[0];
      const price = priceAxis(xs[0] ?? 0, xs.at(-1) ?? 0, s);
      const deepest = Math.max(
        bids.length === 0 ? 0 : lotsGeometry(bids.at(-1)?.qty ?? 0n, s),
        asks.length === 0 ? 0 : lotsGeometry(asks.at(-1)?.qty ?? 0n, s),
      );
      axesRef.current = { price, size: depthSizeAxis(deepest, s) };
      // Bids grow to the left edge and asks to the right one.
      if (price !== null && xs.length > 0) {
        xs[0] = price.domain[0];
        xs[xs.length - 1] = price.domain[1];
      }
    }
    plot.current?.setData(data);
  }, [bids, asks, tick, lot, version, detail]);

  const s = scaleOf(tick, lot);
  const at = hover === null ? null : depthAt(bids, asks, hover.value, s);
  const bestBid = bids[0];
  const bestAsk = asks[0];
  const midTwice =
    bestBid === undefined || bestAsk === undefined ? null : bestBid.price + bestAsk.price;
  const total = (q: BookLevel['qty']) =>
    compareDecimal(contractSize, ONE) === 0
      ? formatQuantity(q, lot)
      : showUnderlyingSize(q, lot, contractSize);
  // The pills on the price axis: the mid's, and the hovered level's price.
  const midText =
    bestBid === undefined || bestAsk === undefined
      ? null
      : `mid ${showMidPrice(bestBid.price, bestAsk.price, tick)}`;
  const pillW = (text: string) => text.length * DIGIT_PX + 12;
  const pills: { left: number; w: number }[] = [];
  if (frame !== null && frame.mid !== null && midText !== null)
    pills.push({ left: frame.mid, w: pillW(midText) });
  const priceText = at === null ? null : showPrice(at.level.price, tick);
  if (hover !== null && priceText !== null) pills.push({ left: hover.x, w: pillW(priceText) });
  const clamp = (left: number, w: number) =>
    frame === null ? left : Math.min(Math.max(left, w / 2), frame.width - w / 2);
  return (
    <div className={styles.wrap} data-detail={detail}>
      <div ref={el} className={styles.plot} aria-hidden="true" />
      {detail && frame !== null && (
        <div
          className={styles.overlay}
          style={{
            left: `${String(frame.left)}px`,
            top: `${String(frame.top)}px`,
            width: `${String(frame.width)}px`,
            height: `${String(frame.height)}px`,
          }}
          aria-hidden="true"
        >
          {frame.marks.map((m, n) => {
            const w = m.text.length * DIGIT_PX;
            // Inside the plot: the first and last marks stand half a step in.
            const left = clamp(m.left, w);
            const hidden = pills.some((p) => Math.abs(p.left - left) < (p.w + w) / 2 + 4);
            return hidden ? null : (
              <span
                key={n}
                className={styles.priceMark}
                style={{ left: `${String(left)}px` }}
                data-testid="depth-price-mark"
              >
                {m.text}
              </span>
            );
          })}
          {frame.mid !== null && midText !== null && (
            <span
              className={styles.midPill}
              style={{ left: `${String(clamp(frame.mid, pillW(midText)))}px` }}
              data-testid="depth-mid"
            >
              {midText}
            </span>
          )}
          {hover !== null && at !== null && priceText !== null && (
            <>
              <span className={styles.crossX} style={{ left: `${String(hover.x)}px` }} />
              <span className={styles.crossY} style={{ top: `${String(hover.y)}px` }} />
              <span
                className={styles.dot}
                data-side={at.side}
                style={{ left: `${String(hover.x)}px`, top: `${String(hover.y)}px` }}
              />
              <span
                className={styles.pricePill}
                style={{ left: `${String(clamp(hover.x, pillW(priceText)))}px` }}
                data-testid="depth-price-pill"
              >
                {priceText}
              </span>
              <span
                className={styles.totalPill}
                style={{ top: `${String(hover.y)}px` }}
                data-testid="depth-total-pill"
              >
                {total(at.level.qty)}
              </span>
            </>
          )}
        </div>
      )}
      {at !== null && hover !== null && frame !== null && (
        <Readout
          side={at.side}
          price={priceText ?? ''}
          total={total(at.level.qty)}
          unit={unit}
          away={midTwice === null ? null : fromMid(at.level.price, midTwice, tick)}
          px={frame.left + hover.px}
          py={frame.top + hover.py}
          box={{ width: frame.left + frame.width, height: frame.top + frame.height }}
        />
      )}
    </div>
  );
}

/** The hover tooltip: 10 px right of and under the pointer, flipped where it does not fit. */
function Readout({
  side,
  price,
  total,
  unit,
  away,
  px,
  py,
  box,
}: {
  side: 'bid' | 'ask';
  price: string;
  total: string;
  unit: string;
  away: ReturnType<typeof fromMid> | null;
  px: number;
  py: number;
  box: { width: number; height: number };
}) {
  const ref = useRef<HTMLSpanElement>(null);
  const [size, setSize] = useState({ w: 200, h: 40 });
  // Measured when its text changes: the flip needs its real size.
  useLayoutEffect(() => {
    const r = ref.current;
    if (r === null) return;
    const w = r.offsetWidth;
    const h = r.offsetHeight;
    if (w > 0) setSize((s) => (s.w === w && s.h === h ? s : { w, h }));
  }, [side, price, total, unit, away?.away, away?.bps]);
  const left = px + 10 + size.w > box.width ? px - 10 - size.w : px + 10;
  const top = py + 10 + size.h > box.height ? py - 10 - size.h : py + 10;
  return (
    <span
      ref={ref}
      className={styles.readout}
      data-side={side}
      data-testid="depth-readout"
      style={{ left: `${String(Math.max(0, left))}px`, top: `${String(Math.max(0, top))}px` }}
    >
      <span>
        <span className={styles.sideWord}>{side === 'bid' ? 'Bid' : 'Ask'}</span> {price} · total{' '}
        {total}
        {unit === '' ? '' : ` ${unit}`}
      </span>
      {away !== null && away.side !== 'at' && (
        <span className={styles.away}>
          {away.away} {away.side} mid · {away.bps} bps
        </span>
      )}
    </span>
  );
}
