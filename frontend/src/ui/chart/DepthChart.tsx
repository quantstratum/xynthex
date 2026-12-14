// The cumulative depth chart of the order book (XM8-02), on uPlot. Prices
// and quantities become numbers in `geometry.ts`; every label, the size
// axis and the hover readout included, is formatted by `units.ts` from the
// exact levels.

import { useEffect, useRef, useState } from 'react';
import uPlot from 'uplot';
import 'uplot/dist/uPlot.min.css';
import type { BookLevel } from '../../store/book';
import { formatPrice, formatQuantity, lotCount, type PublishedDecimal } from '../../units';
import { depthAt, depthData, depthMidX, scaleOf, sizeTicks, type Scale } from './geometry';
import styles from './DepthChart.module.css';

function token(name: string, fallback: string): string {
  if (typeof getComputedStyle === 'undefined') return fallback;
  const v = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
  return v === '' ? fallback : v;
}

interface Latest {
  bids: readonly BookLevel[];
  asks: readonly BookLevel[];
  scale: Scale;
  lot: PublishedDecimal;
}

/**
 * Cumulative bids (left) and asks (right), given as running totals. With
 * `detail` (the Depth tab) it has a size axis and a hover readout.
 */
export function DepthChart({
  bids,
  asks,
  tick,
  lot,
  version,
  detail = false,
}: {
  bids: readonly BookLevel[];
  asks: readonly BookLevel[];
  tick: PublishedDecimal;
  lot: PublishedDecimal;
  version: number;
  detail?: boolean;
}) {
  const el = useRef<HTMLDivElement>(null);
  const plot = useRef<uPlot | null>(null);
  // The levels the uPlot callbacks read (set after each render).
  const latestRef = useRef<Latest | null>(null);
  const [hover, setHover] = useState<number | null>(null);

  useEffect(() => {
    latestRef.current = { bids, asks, scale: scaleOf(tick, lot), lot };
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
    const grid = token('--border-subtle', '#2a3140');
    // Bids fall from left to right: each interval takes the point on its
    // right (the shallower level's total, the size bid at that price or
    // better); asks rise: each takes the point on its left. As `depthAt`.
    const bidPath = uPlot.paths.stepped?.({ align: -1 });
    const askPath = uPlot.paths.stepped?.({ align: 1 });
    // The size axis' marks, from `splits` to its `values` (same call).
    let marks: { at: number; lots: number }[] = [];
    const p = new uPlot(
      {
        width: host.clientWidth || 300,
        height: host.clientHeight || 74,
        legend: { show: false },
        cursor: detail
          ? { x: true, y: false, points: { show: false }, drag: { x: false, y: false } }
          : { show: false },
        scales: { x: { time: false }, y: { range: (_u, _min, max) => [0, max > 0 ? max : 1] } },
        axes: [
          { show: false },
          detail
            ? {
                size: 56,
                stroke: muted,
                font: `11px ${token('--font-num', 'monospace')}`,
                grid: { stroke: grid, width: 1 },
                ticks: { show: false },
                splits: (u) => {
                  const s = latestRef.current?.scale;
                  marks = s === undefined ? [] : sizeTicks(u.scales['y']?.max ?? 0, s);
                  return marks.map((m) => m.at);
                },
                values: () => {
                  const l = latestRef.current?.lot;
                  // Never throws inside uPlot: a mark past a safe integer has no label.
                  return marks.map((m) =>
                    l === undefined || !Number.isSafeInteger(m.lots)
                      ? ''
                      : formatQuantity(lotCount(m.lots), l),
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
              if (x === null) return;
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
            },
          ],
          ...(detail
            ? {
                setCursor: [
                  (u) => {
                    const left = u.cursor.left;
                    setHover(left === undefined || left < 0 ? null : u.posToVal(left, 'x'));
                  },
                ],
              }
            : {}),
        },
        series: [
          {},
          {
            stroke: buy,
            fill: token('--buy-depth', '#22c38e38'),
            width: 1,
            ...(bidPath === undefined ? {} : { paths: bidPath }),
            points: { show: false },
          },
          {
            stroke: sell,
            fill: token('--sell-depth', '#f4516c38'),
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
  }, [detail]);

  useEffect(() => {
    plot.current?.setData(depthData(bids, asks, scaleOf(tick, lot)));
  }, [bids, asks, tick, lot, version]);

  const at = hover === null ? null : depthAt(bids, asks, hover, scaleOf(tick, lot));
  return (
    <div className={styles.wrap}>
      <div ref={el} className={styles.plot} aria-hidden="true" />
      {at !== null && (
        <span className={styles.readout} data-side={at.side} data-testid="depth-readout">
          {at.side === 'bid' ? 'Bid' : 'Ask'} {formatPrice(at.level.price, tick)} · total{' '}
          {formatQuantity(at.level.qty, lot)}
        </span>
      )}
    </div>
  );
}
