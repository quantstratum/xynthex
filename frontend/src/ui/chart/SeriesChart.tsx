// The chart wrapper (ADR 0015 decision 4): the only place where a value
// becomes a `number`, and only as geometry. A value is never shown from a
// number and never sent: the y axis has no labels, and the values shown
// beside the chart are the published strings (ECON 2.2 rule 3). The one
// text the chart draws is the time axis: simulated time, labelled in UTC
// through `units.formatSimTime`, so it never reads as local wall time.

import { useEffect, useRef } from 'react';
import uPlot from 'uplot';
import 'uplot/dist/uPlot.min.css';
import { SERIES_KEPT, type Point } from '../../store/market';
import { formatPublished, formatSimTime } from '../../units';
import styles from '../Views.module.css';

/** Seconds since the epoch as geometry for the time axis. */
const seconds = (t: bigint): number => Number(t / 1_000_000n) / 1000;

/** Parallel arrays for uPlot: x in seconds, y as geometry. */
export function toSeries(points: readonly Point[]): [number[], number[]] {
  return [points.map((p) => seconds(p.t)), points.map((p) => Number(p.value))];
}

/**
 * A UTC axis label for a tick at `s` seconds: the time part of
 * `formatSimTime`, with milliseconds when ticks are under a second apart so
 * labels do not repeat (N5 of !98).
 */
export function axisLabel(s: number, spacing = 1): string {
  const ns = BigInt(Math.round(s * 1000)) * 1_000_000n;
  return formatSimTime(ns < 0n ? 0n : ns).slice(11, spacing < 1 ? 23 : 19);
}

/** The labels of an axis's ticks. */
export function axisLabels(splits: readonly number[]): string[] {
  const a = splits[0];
  const b = splits[1];
  const spacing = a !== undefined && b !== undefined ? Math.abs(b - a) : 1;
  return splits.map((s) => axisLabel(s, spacing));
}

/**
 * True when `points` does not continue the series held: empty, or its
 * newest point is older than the newest held, or its oldest is older than
 * the oldest held (the store's buffer was reset, for example for another
 * run): the chart then rebuilds instead of appending (N1 of !98).
 */
export function breaks(
  points: readonly Point[],
  first: bigint | null,
  last: bigint | null,
): boolean {
  if (points.length === 0) return last !== null;
  const newest = points[points.length - 1]?.t ?? 0n;
  const oldest = points[0]?.t ?? 0n;
  return (last !== null && newest < last) || (first !== null && oldest < first);
}

/**
 * Append the points of `points` newer than the last one held, and keep at
 * most `SERIES_KEPT`: no rebuild of the whole series on every update.
 */
export function appendSeries(
  data: [number[], number[]],
  last: bigint | null,
  points: readonly Point[],
): bigint | null {
  let newest = last;
  for (const p of points) {
    if (newest !== null && p.t <= newest) continue;
    data[0].push(seconds(p.t));
    data[1].push(Number(p.value));
    newest = p.t;
  }
  const extra = data[0].length - SERIES_KEPT;
  if (extra > 0) {
    data[0].splice(0, extra);
    data[1].splice(0, extra);
  }
  return newest;
}

export function SeriesChart({
  title,
  points,
  version,
  height = 140,
}: {
  title: string;
  points: readonly Point[];
  /** The store's change signal for `points` (the buffer is reused). */
  version: number;
  height?: number;
}) {
  const host = useRef<HTMLDivElement>(null);
  const plot = useRef<uPlot | null>(null);
  const data = useRef<[number[], number[]]>([[], []]);
  const last = useRef<bigint | null>(null);
  const first = useRef<bigint | null>(null);

  useEffect(() => {
    const el = host.current;
    if (!el) return;
    data.current = [[], []];
    last.current = null;
    // No 2D canvas (a test environment, or a browser without one): no plot;
    // the published values still show.
    if (document.createElement('canvas').getContext('2d') === null) return;
    try {
      plot.current = new uPlot(
        {
          width: el.clientWidth || 300,
          height,
          legend: { show: false },
          scales: { x: { time: false } },
          axes: [{ values: (_u, splits) => axisLabels(splits) }, { values: () => [] }],
          series: [{}, { stroke: 'currentColor', width: 1 }],
        },
        data.current,
        el,
      );
    } catch {
      // No canvas (a test environment): the published values still show.
      plot.current = null;
    }
    const observer =
      typeof ResizeObserver === 'undefined'
        ? null
        : new ResizeObserver(() => {
            plot.current?.setSize({ width: el.clientWidth || 300, height });
          });
    observer?.observe(el);
    return () => {
      observer?.disconnect();
      plot.current?.destroy();
      plot.current = null;
    };
  }, [height]);

  useEffect(() => {
    if (breaks(points, first.current, last.current)) {
      data.current = [[], []];
      last.current = null;
    }
    first.current = points[0]?.t ?? null;
    last.current = appendSeries(data.current, last.current, points);
    plot.current?.setData(data.current);
  }, [points, version]);

  const tail = points[points.length - 1];
  return (
    <section className={styles.panel} aria-label={`chart ${title}`}>
      <h3 className={styles.title}>
        {title}:{' '}
        {tail === undefined
          ? 'none yet'
          : `${formatPublished(tail.value)} at ${formatSimTime(tail.t)} UTC`}
      </h3>
      <div ref={host} />
    </section>
  );
}
