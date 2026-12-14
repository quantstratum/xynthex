import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import {
  available,
  equityChange,
  showChangePercent,
  healthPosition,
  marginHealth,
  percentOfCollateral,
} from '../src/store/portfolio';
import { AXIS_INCREMENTS, formatAxis, formatGeometryShort, skewRange } from '../src/store/volMath';
import { formatExact } from '../src/units';
import type { CollateralView } from '../src/wire/orders';

const view = (
  equity: bigint,
  mm: bigint,
  collateral = equity,
  im = 4_000n,
  cash = 0n,
): CollateralView =>
  ({ seq: 1n, t: 0n, cash, xyz: 0n, equity, collateral, im, mm }) as unknown as CollateralView;

describe('portfolio figures', () => {
  it('margin health is collateral over MM, the venue test: due under 1x, warning under 2x', () => {
    const h = marginHealth(view(25_412n, 2_090n));
    expect(h.zone).toBe('healthy');
    expect(h.ratio && formatExact(h.ratio)).toBe('12.16');
    expect(marginHealth(view(3_000n, 2_000n)).zone).toBe('warning');
    // The venue's test is strict: collateral equal to MM is not due.
    expect(marginHealth(view(2_000n, 2_000n)).zone).toBe('warning');
    expect(marginHealth(view(1_999n, 2_000n)).zone).toBe('liquidation');
    // XYZ and long options lift equity, not collateral.
    const rich = marginHealth(view(9_000n, 2_000n, 1_500n));
    expect(rich.zone).toBe('liquidation');
    expect(rich.ratio && formatExact(rich.ratio)).toBe('0.75');
    // Negative cash or equity is due whatever the ratio.
    expect(marginHealth(view(9_000n, 2_000n, 9_000n, 0n, -1n)).zone).toBe('liquidation');
    expect(marginHealth(view(-1n, 0n, 0n)).zone).toBe('liquidation');
    expect(marginHealth(view(1n, 0n)).zone).toBe('none');
  });

  it('percent of collateral and available', () => {
    const p = percentOfCollateral(4_180n, view(0n, 0n, 25_380n));
    expect(p && formatExact(p)).toBe('16.5');
    expect(available(view(0n, 0n, 25_380n, 4_180n))).toBe(21_200n);
  });

  it('the change percent is signed from the change, and "<0.01%" when it rounds to 0', () => {
    const tiny = equityChange([{ equity: 10_100_000_000_000n }, { equity: 10_099_715_860_000n }]);
    expect(tiny && tiny.percent && showChangePercent(tiny.delta, tiny.percent)).toBe('-<0.01%');
    const up = equityChange([{ equity: 25_000n }, { equity: 25_412n }]);
    expect(up && up.percent && showChangePercent(up.delta, up.percent)).toBe('+1.65%');
    const down = equityChange([{ equity: 25_000n }, { equity: 24_588n }]);
    expect(down && down.percent && showChangePercent(down.delta, down.percent)).toBe('-1.65%');
    const flat = equityChange([{ equity: 25_000n }, { equity: 25_000n }]);
    expect(flat && flat.percent && showChangePercent(flat.delta, flat.percent)).toBe('0.00%');
  });

  it('the equity axis labels are compact, with the decimals the tick step needs', () => {
    expect(formatGeometryShort(10_099_800, 100)).toBe('10.0998M');
    expect(formatGeometryShort(10_100_000, 50_000)).toBe('10.10M');
    expect(formatGeometryShort(25_400, 100)).toBe('25.4k');
    expect(formatGeometryShort(25_000, 0)).toBe('25.0k');
  });

  it('chain axes: decimals from the step, so a small skew never reads 0.0 on every tick', () => {
    expect([-0.4, -0.2, 0, 0.2].map((v) => formatAxis(v, 0.2, 1))).toEqual([
      '-0.4',
      '-0.2',
      '0.0',
      '0.2',
    ]);
    expect([0.05, 0.1].map((v) => formatAxis(v, 0.05, 1))).toEqual(['0.05', '0.10']);
    expect(formatAxis(46, 2)).toBe('46');
    expect(formatAxis(0.0012, 0.0002, 4)).toBe('0.0012');
  });

  it('the skew axis spans at least -1 to +1 vol points', () => {
    expect(skewRange(-0.03, 0.02)).toEqual([-1, 1]);
    const [lo, hi] = skewRange(-2.5, 0.4);
    // Beyond the floor: 5% of the 3.5 span as room below; the +1 floor stays.
    expect(lo).toBeCloseTo(-2.675, 9);
    expect(hi).toBe(1);
    expect(skewRange(null, null)).toEqual([-1, 1]);
  });

  it('around 1M one unit holds for the whole axis, and 1/2/5 steps are exact', () => {
    const axis = [999_800, 999_900, 1_000_000, 1_000_100];
    const largest = Math.max(...axis);
    expect(axis.map((v) => formatGeometryShort(v, 100, largest))).toEqual([
      '0.9998M',
      '0.9999M',
      '1.0000M',
      '1.0001M',
    ]);
    const below = [999_000, 999_500];
    expect(below.map((v) => formatGeometryShort(v, 500, 999_500))).toEqual(['999.0k', '999.5k']);
    // A step of 5 x 10^n: every label differs by exactly the step.
    expect([10_099_500, 10_099_550].map((v) => formatGeometryShort(v, 50, 10_099_550))).toEqual([
      '10.09950M',
      '10.09955M',
    ]);
    expect(
      AXIS_INCREMENTS.some((x) => Math.abs(x / 10 ** Math.floor(Math.log10(x)) - 2.5) < 1e-9),
    ).toBe(false);
  });

  it('a KPI value is never ellipsized: it steps down in size to fit', () => {
    const css = readFileSync(join(process.cwd(), 'src', 'ui', 'Portfolio.module.css'), 'utf8');
    const rule = /\.cardValue \{([^}]*)\}/.exec(css)?.[1] ?? '';
    expect(rule).not.toContain('ellipsis');
    expect(rule).not.toContain('overflow: hidden');
    expect(rule).toContain('var(--chars');
  });

  it('equity change since the first view', () => {
    const c = equityChange([{ equity: 25_000n }, { equity: 25_412n }]);
    expect(c?.delta).toBe(412n);
    expect(c?.percent && formatExact(c.percent)).toBe('1.65');
    expect(equityChange([])).toBeNull();
  });

  it('the health marker is clipped at 4x', () => {
    expect(formatExact(healthPosition({ mantissa: 200n, scale: 2 }), 0)).toBe('50');
    expect(formatExact(healthPosition({ mantissa: 1216n, scale: 2 }), 0)).toBe('100');
    expect(formatExact(healthPosition({ mantissa: -50n, scale: 2 }), 0)).toBe('0');
  });
});
