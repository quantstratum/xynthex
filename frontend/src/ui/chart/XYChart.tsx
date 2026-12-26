// A small uPlot chart of derived figures against a numeric x axis (the IV
// smile by strike, the term structure by days, the equity curve by
// time). Its inputs are geometry already (indicators or chart
// coordinates), never shown as values; the axis labels come formatted.

import { useLayoutEffect, useRef } from 'react';
import { useThemeName } from '../theme';
import uPlot from 'uplot';
import 'uplot/dist/uPlot.min.css';
import { AXIS_INCREMENTS, fitRange } from '../../store/volMath';
import styles from './XYChart.module.css';

export interface XYSeries {
  readonly label: string;
  readonly values: readonly (number | null)[];
  /** A CSS colour (a design token through `var()` is read from the host). */
  readonly stroke: string;
  readonly width?: number;
  readonly dash?: readonly number[];
  readonly points?: boolean;
  readonly fill?: string;
  /** Cut where a value is missing, instead of joined over it. */
  readonly gaps?: boolean;
}

/**
 * The x axis' height in px: uPlot's 5 px gap, an 11 px label (its comma's
 * tail included) and room below it.
 */
export const X_AXIS_SIZE = 26;

/** A design token's value on `el` (`var(--x)` resolved), for the canvas. */
function resolve(el: HTMLElement, colour: string): string {
  const m = /^var\((--[\w-]+)\)$/.exec(colour);
  if (m?.[1] === undefined) return colour;
  return getComputedStyle(el).getPropertyValue(m[1]).trim() || colour;
}

export function XYChart({
  label,
  x,
  series,
  height,
  xLabel,
  yLabel,
  yRange,
  markX,
  xSplits,
  xSpace,
  ySpace,
  xTicks,
  bands = [],
  onHover,
  point = null,
}: {
  /** The accessible name (the chart is an image; its figures are in the table beside it). */
  label: string;
  x: readonly number[];
  series: readonly XYSeries[];
  /**
   * The plot's height in px, or `'fill'`: as tall as its positioned parent
   * (which sets the least height), resized with it.
   */
  height: number | 'fill';
  xLabel: (v: number) => string;
  /** A y tick's label; `step` is the distance between ticks, for the decimals it needs. */
  yLabel: (v: number, step: number, largest: number) => string;
  /** The y range from the data's min and max (uPlot's own when absent). */
  yRange?: ((min: number | null, max: number | null) => [number, number]) | undefined;
  /** A vertical line (the forward on the smile), or null. */
  markX?: number | null;
  /** Filled bands between two series (indexes into `series`). */
  bands?: readonly { readonly upper: number; readonly lower: number; readonly fill: string }[];
  /** The x index under the pointer, or null when it leaves (a tooltip beside the chart). */
  onHover?: (index: number | null) => void;
  /** A highlighted point (the selected contract), in chart coordinates. */
  point?: { readonly x: number; readonly y: number } | null;
  /** The x axis labels at exactly these values (each expiry), instead of uPlot's. */
  xSplits?: readonly number[];
  /** The least room between two x labels, in px (wider labels need more). */
  xSpace?: number;
  /** The least room between two y labels, in px (uPlot's 30 by default). */
  ySpace?: number;
  /**
   * Labels drawn by this chart under the x axis, instead of uPlot's (which
   * may drop some): one per value, a `strong` one always drawn and
   * highlighted, any other skipped only when it would overlap a drawn one.
   */
  xTicks?: readonly { readonly x: number; readonly label: string; readonly strong?: boolean }[];
}) {
  const host = useRef<HTMLDivElement>(null);
  const plot = useRef<uPlot | null>(null);
  const mark = useRef<number | null>(markX ?? null);
  const dot = useRef<{ x: number; y: number } | null>(point);
  const hover = useRef(onHover);
  const ticks = useRef(xTicks);
  const range = useRef(yRange);
  // The colours are read from the tokens when the chart is built, so a
  // theme change (print included, which turns the page light) rebuilds it;
  // in a layout effect, so the print snapshot has the new colours.
  const theme = useThemeName();
  const shape = `${series.map((s) => `${s.label}:${s.stroke}`).join('|')}#${String(bands.length)}#${String(onHover !== undefined)}`;

  useLayoutEffect(() => {
    const el = host.current;
    if (el === null || document.createElement('canvas').getContext('2d') === null) return;
    const tall = () => (height === 'fill' ? el.clientHeight || 180 : height);
    const grid = resolve(el, 'var(--border-subtle)');
    const text = resolve(el, 'var(--text-muted)');
    const font = '11px "Geist Mono", monospace';
    try {
      plot.current = new uPlot(
        {
          width: el.clientWidth || 300,
          height: tall(),
          legend: { show: false },
          cursor:
            onHover === undefined ? { show: false } : { x: true, y: false, points: { show: true } },
          ...(bands.length === 0
            ? {}
            : {
                bands: bands.map((b) => ({
                  series: [b.upper + 1, b.lower + 1] as [number, number],
                  fill: resolve(el, b.fill),
                })),
              }),
          scales: {
            // Fitted to the plotted points and the marker, not to uPlot's
            // rounded range (a smile over strikes 850 to 1,150 drew from 600
            // to 1,400).
            x: {
              time: false,
              range: (u, min, max) =>
                fitRange(
                  (u.data[0] as readonly number[] | undefined) ?? [],
                  u.data.slice(1) as readonly (readonly (number | null)[])[],
                  undefined,
                  mark.current,
                ) ?? [min, max],
            },
            ...(yRange === undefined
              ? {}
              : { y: { range: (_u, min, max) => (range.current ?? yRange)(min, max) } }),
          },
          axes: [
            {
              stroke: text,
              font,
              grid: { stroke: grid, width: 1 },
              ticks: { show: false },
              space: xSpace ?? 50,
              // As tall as a label and its gap (uPlot's 50 left 30 px blank
              // under the strikes, which pushed them off a short panel).
              size: X_AXIS_SIZE,
              ...(xSplits === undefined ? {} : { splits: () => [...xSplits] }),
              values: (_u, s) => (ticks.current === undefined ? s.map(xLabel) : s.map(() => '')),
            },
            {
              stroke: text,
              font,
              grid: { stroke: grid, width: 1 },
              ticks: { show: false },
              // As wide as the widest label (measured), so none is cut.
              size: (u, values) => {
                // uPlot calls this before the first values exist (null then).
                const labels = (values as readonly string[] | null | undefined) ?? [];
                if (labels.length === 0) return 44;
                u.ctx.save();
                u.ctx.font = font;
                const w = Math.max(...labels.map((v) => u.ctx.measureText(v).width));
                u.ctx.restore();
                return Math.max(44, Math.ceil(w) + 12);
              },
              ...(ySpace === undefined ? {} : { space: ySpace }),
              // Steps of 1, 2 or 5 x 10^n, so a label's decimals can be exact.
              incrs: [...AXIS_INCREMENTS],
              values: (_u, s, _i, _space, step) => {
                // One unit for the whole axis: from its largest tick.
                const largest = Math.max(0, ...s.map((v) => Math.abs(v)));
                return s.map((v) => yLabel(v, step, largest));
              },
            },
          ],
          series: [
            {},
            ...series.map((s) => ({
              stroke: resolve(el, s.stroke),
              width: s.width ?? 1.5,
              ...(s.dash ? { dash: [...s.dash] } : {}),
              ...(s.fill ? { fill: resolve(el, s.fill) } : {}),
              points: {
                show: s.points ?? false,
                size: 6,
                stroke: resolve(el, s.stroke),
                fill: resolve(el, 'var(--bg-panel)'),
              },
              spanGaps: s.gaps !== true,
            })),
          ],
          hooks: {
            setCursor: [
              (u) => {
                const i = u.cursor.idx;
                hover.current?.(i === undefined || i === null ? null : i);
              },
            ],
            draw: [
              (u) => {
                const list = ticks.current;
                if (list === undefined) return;
                const ctx = u.ctx;
                const r = uPlot.pxRatio;
                ctx.save();
                ctx.font = `${String(11 * r)}px "Geist Mono", monospace`;
                ctx.textAlign = 'center';
                ctx.textBaseline = 'top';
                const y = u.bbox.top + u.bbox.height + 6 * r;
                const placed: [number, number][] = [];
                const fits = (a: number, b: number) =>
                  placed.every(([l, h]) => b + 6 * r < l || a - 6 * r > h);
                // The strong labels first, so a neighbour gives way to them.
                const rank = (t: { strong?: boolean }) => (t.strong === true ? 1 : 0);
                const order = [...list].sort((a, b) => rank(b) - rank(a));
                for (const t of order) {
                  const x = u.valToPos(t.x, 'x', true);
                  const w = ctx.measureText(t.label).width;
                  if (t.strong !== true && !fits(x - w / 2, x + w / 2)) continue;
                  placed.push([x - w / 2, x + w / 2]);
                  ctx.fillStyle = t.strong === true ? resolve(el, 'var(--accent-text)') : text;
                  ctx.fillText(t.label, x, y);
                }
                ctx.restore();
              },
              (u) => {
                const p = dot.current;
                if (p === null) return;
                const ctx = u.ctx;
                ctx.save();
                ctx.strokeStyle = resolve(el, 'var(--accent-default)');
                ctx.lineWidth = 2;
                ctx.beginPath();
                ctx.arc(u.valToPos(p.x, 'x', true), u.valToPos(p.y, 'y', true), 6, 0, 2 * Math.PI);
                ctx.stroke();
                ctx.restore();
              },
              (u) => {
                const v = mark.current;
                if (v === null) return;
                const px = u.valToPos(v, 'x', true);
                const ctx = u.ctx;
                ctx.save();
                ctx.strokeStyle = resolve(el, 'var(--option-atm)');
                ctx.setLineDash([3, 3]);
                ctx.beginPath();
                ctx.moveTo(px, u.bbox.top);
                ctx.lineTo(px, u.bbox.top + u.bbox.height);
                ctx.stroke();
                ctx.restore();
              },
            ],
          },
        },
        [[], ...series.map(() => [])],
        el,
      );
    } catch {
      plot.current = null;
    }
    const observer =
      typeof ResizeObserver === 'undefined'
        ? null
        : new ResizeObserver(() => {
            plot.current?.setSize({ width: el.clientWidth || 300, height: tall() });
          });
    observer?.observe(el);
    return () => {
      observer?.disconnect();
      plot.current?.destroy();
      plot.current = null;
    };
    // The chart is rebuilt only when its series change shape or the theme
    // changes, not per value.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [height, shape, theme]);

  useLayoutEffect(() => {
    mark.current = markX ?? null;
    dot.current = point;
    hover.current = onHover;
    ticks.current = xTicks;
    range.current = yRange;
    plot.current?.setData([[...x], ...series.map((s) => [...s.values])] as uPlot.AlignedData);
  });

  return (
    <div
      ref={host}
      className={styles.host}
      role="img"
      aria-label={label}
      data-fill={height === 'fill' ? '' : undefined}
      style={height === 'fill' ? { position: 'absolute', inset: 0 } : { height }}
    />
  );
}
