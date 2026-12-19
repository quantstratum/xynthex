// Your fills on the chart: one marker per bar and side, B or S with the
// quantity filled, not one arrow per fill stacked up the bar.
import { describe, expect, it } from 'vitest';
import type { FillEvent } from '../src/store/account';
import { fillMarkers } from '../src/ui/chart/CandleChart';
import type { Lots, PublishedDecimal, Ticks } from '../src/units';

const S = 1_000_000_000n;
const fill = (sec: bigint, side: 'buy' | 'sell', qty: bigint): FillEvent => ({
  acctSeq: sec,
  t: sec * S,
  orderId: 1n,
  instrument: 42,
  side,
  price: 1_000n as Ticks,
  qty: qty as Lots,
  replayed: false,
});
const colors = { buy: 'green', sell: 'red' };

describe('fill markers', () => {
  it('sums the fills of a bar by side: one B and one S, each with its quantity', () => {
    const fills = [
      ...Array.from({ length: 40 }, (_, k) => fill(900n + BigInt(k), 'buy', 25n)),
      fill(1_000n, 'sell', 300n),
      fill(1_700n, 'sell', 700n),
      fill(1_900n, 'buy', 1n),
    ];
    const m = fillMarkers(fills, 900, new Set([900, 1_800]), '1' as PublishedDecimal, colors);
    expect(m.map((x) => [x.time, x.text, x.position, x.color])).toEqual([
      [900, 'S 1,000', 'aboveBar', 'red'],
      [900, 'B 1,000', 'belowBar', 'green'],
      [1_800, 'B 1', 'belowBar', 'green'],
    ]);
  });

  it("shows the quantity in the instrument's unit and leaves out bars not drawn", () => {
    const m = fillMarkers(
      [fill(10n, 'buy', 1_500n), fill(5_000n, 'buy', 1n)],
      60,
      new Set([0]),
      '0.001' as PublishedDecimal,
      colors,
    );
    expect(m.map((x) => x.text)).toEqual(['B 1.500']);
  });
});
