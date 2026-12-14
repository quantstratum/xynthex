// @vitest-environment jsdom
// The Depth chart's uPlot options: the step direction of each side and the
// size axis.
import { act, cleanup, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

// The uPlot options the Depth chart builds, through a stand-in.
interface Axis {
  splits?: (u: unknown) => number[];
  values?: (u: unknown, splits: number[]) => string[];
}
interface Opts {
  series: { paths?: { align: number } }[];
  axes: Axis[];
  hooks: {
    draw?: ((u: unknown) => void)[];
    setCursor?: ((u: unknown) => void)[];
  };
}
const plots = vi.hoisted(() => ({ opts: [] as Opts[], data: [] as unknown[] }));
vi.mock('uplot', () => ({
  default: class {
    static paths = { stepped: (o: { align: number }) => ({ align: o.align }) };
    static pxRatio = 1;
    constructor(o: Opts) {
      plots.opts.push(o);
    }
    setData(d: unknown) {
      plots.data.push(d);
    }
    setSize() {}
    destroy() {}
  },
}));

import type { BookLevel } from '../src/store/book';
import { DepthChart } from '../src/ui/chart/DepthChart';
import { scaleOf, sizeTicks } from '../src/ui/chart/geometry';
import { publishedFromWire, type Lots, type Ticks } from '../src/units';

afterEach(cleanup);
let restore: (() => void) | null = null;
beforeEach(() => {
  plots.opts.length = 0;
  plots.data.length = 0;
  const proto = HTMLCanvasElement.prototype;
  const original = Object.getOwnPropertyDescriptor(proto, 'getContext');
  proto.getContext = (() => ({})) as unknown as HTMLCanvasElement['getContext'];
  restore = () => {
    if (original) Object.defineProperty(proto, 'getContext', original);
  };
});
afterEach(() => {
  restore?.();
});

const tick = publishedFromWire('0.5');
const lot = publishedFromWire('0.01');
const lv = (price: bigint, qty: bigint): BookLevel => ({
  price: price as Ticks,
  qty: qty as Lots,
});

describe('the depth chart', () => {
  it('bids step to the right point, asks to the left: the curve is the readout total', () => {
    render(
      <DepthChart
        bids={[lv(2000n, 100n)]}
        asks={[lv(2004n, 300n)]}
        tick={tick}
        lot={lot}
        version={0}
        detail
      />,
    );
    const o = plots.opts.at(-1);
    expect(o?.series[1]?.paths).toEqual({ align: -1 });
    expect(o?.series[2]?.paths).toEqual({ align: 1 });
  });

  it('a size past 2^53 lots: safe marks only, labelled, and nothing throws', () => {
    const s = scaleOf(tick, lot);
    const marks = sizeTicks(5e16 * s.lot, s);
    // The step itself (2e16 lots) is past a safe integer: no marks, no throw.
    expect(marks).toEqual([]);
    // Just under the limit, the marks are kept.
    expect(sizeTicks(8e15 * s.lot, s).map((m) => m.lots)).toEqual([2e15, 4e15, 6e15, 8e15]);
    expect(marks.every((m) => Number.isSafeInteger(m.lots))).toBe(true);
    const huge = 2n ** 60n;
    render(
      <DepthChart
        bids={[lv(2000n, huge)]}
        asks={[lv(2004n, huge)]}
        tick={tick}
        lot={lot}
        version={0}
        detail
      />,
    );
    const axis = plots.opts.at(-1)?.axes[1];
    const u = { scales: { y: { max: 1.2e18 * s.lot } } };
    let labels: string[] = [];
    expect(() => {
      const at = axis?.splits?.(u) ?? [];
      labels = axis?.values?.(u, at) ?? [];
    }).not.toThrow();
    expect(labels.every((l) => /^[0-9.,]*$/.test(l))).toBe(true);
  });

  it('the size axis has two to five marks: the largest 1, 2, 5 step at or below half', () => {
    const s = scaleOf(tick, lot);
    expect(sizeTicks(3.1, s).map((t) => t.lots)).toEqual([100, 200, 300]);
    expect(sizeTicks(171.71, s).map((t) => t.lots)).toEqual([5000, 10000, 15000]);
    expect(sizeTicks(10, s).map((t) => t.lots)).toEqual([500, 1000]);
    expect(sizeTicks(0.02, s).map((t) => t.lots)).toEqual([1, 2]);
    for (const max of [0.03, 0.99, 1.5, 7.77, 42, 99.99, 1234.5]) {
      const n = sizeTicks(max, s).length;
      expect(n).toBeGreaterThanOrEqual(2);
      expect(n).toBeLessThanOrEqual(5);
    }
  });
});

describe('the Depth tab chart (owner request: the price levels visible)', () => {
  // A plot 400 px wide from 998 to 1003, 200 px tall from 0 to 4 (lots x 0.01).
  const fake = (cursor: { left?: number; top?: number } = {}) => ({
    bbox: { left: 0, top: 0, width: 400, height: 200 },
    cursor,
    valToPos: (v: number, scale: string) => (scale === 'x' ? (v - 998) * 80 : 200 - v * 50),
    posToVal: (px: number) => 998 + px / 80,
    ctx: {
      save() {},
      restore() {},
      beginPath() {},
      moveTo() {},
      lineTo() {},
      stroke() {},
      setLineDash() {},
    },
  });
  const chart = () => {
    render(
      <DepthChart
        bids={[lv(2000n, 100n), lv(1998n, 250n)]}
        asks={[lv(2001n, 300n), lv(2004n, 310n)]}
        tick={tick}
        lot={lot}
        version={0}
        unit="XYZ"
        detail
      />,
    );
    const o = plots.opts.at(-1);
    act(() => {
      for (const d of o?.hooks.draw ?? []) d(fake());
    });
    return o;
  };

  it('price marks on a whole step, inside the plot, and a mid pill on the axis', () => {
    chart();
    const marks = screen.getAllByTestId('depth-price-mark').map((m) => m.textContent);
    // A whole price apart (a 0.5 tick, 999 to 1,002), one decimal; the ones
    // under the mid pill (1,000.25) are left out.
    expect(marks).toEqual(['999.0', '1,002.0']);
    expect(screen.getByTestId('depth-mid').textContent).toBe('mid 1,000.25');
  });

  it('the hover snaps to the level: its price and total in pills, the tooltip with the distance to the mid', () => {
    const o = chart();
    act(() => {
      // 998.8: the deepest bid at or above it is 999.00 (1998 ticks), running total 2.50.
      for (const c of o?.hooks.setCursor ?? []) c(fake({ left: (998.8 - 998) * 80, top: 50 }));
    });
    expect(screen.getByTestId('depth-price-pill').textContent).toBe('999.00');
    expect(screen.getByTestId('depth-total-pill').textContent).toBe('2.50');
    expect(screen.getByTestId('depth-readout').textContent).toBe(
      'Bid 999.00 · total 2.50 XYZ1.25 below mid · 12.5 bps',
    );
  });
});
