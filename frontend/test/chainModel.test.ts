import { describe, expect, it } from 'vitest';
import {
  atmIndex,
  atmWithBand,
  forwardAfter,
  inTheMoney,
  ivAtDelta,
  riskReversal,
  strikeWindow,
} from '../src/store/chainModel';
import { publishedFromWire, type PublishedDecimal } from '../src/units';

const p = (s: string): PublishedDecimal => publishedFromWire(s);
const strikes = ['950', '975', '1000', '1025', '1050'].map(p);

describe('the chain model', () => {
  it('the ATM strike is the nearest to the forward, exactly', () => {
    expect(atmIndex(strikes, p('1004.12'))).toBe(2);
    expect(atmIndex(strikes, p('1012.5'))).toBe(2); // a tie goes to the lower strike
    expect(atmIndex(strikes, p('1012.51'))).toBe(3);
    expect(atmIndex(strikes, p('900'))).toBe(0);
    expect(atmIndex(strikes, p('2000'))).toBe(4);
    expect(atmIndex(strikes, null)).toBe(-1);
  });

  it('ITM against the forward: calls below it, puts above it', () => {
    expect(inTheMoney('call', p('1000'), p('1004.12'))).toBe(true);
    expect(inTheMoney('put', p('1000'), p('1004.12'))).toBe(false);
    expect(inTheMoney('put', p('1025'), p('1004.12'))).toBe(true);
    expect(inTheMoney('call', p('1004.12'), p('1004.12'))).toBe(false);
  });

  it('the forward line falls after the last strike below it', () => {
    expect(forwardAfter(strikes, p('1004.12'))).toBe(2);
    expect(forwardAfter(strikes, p('900'))).toBe(-1);
  });

  it('the strikes window is ATM ±n, clipped', () => {
    expect(strikeWindow(5, 2, 1)).toEqual([1, 4]);
    expect(strikeWindow(5, 0, 6)).toEqual([0, 5]);
    expect(strikeWindow(5, 2, null)).toEqual([0, 5]);
    // No forward yet: no ATM, so an empty window (nothing watched), and
    // "All strikes" still every row.
    expect(strikeWindow(80, -1, 6)).toEqual([0, 0]);
    expect(strikeWindow(80, -1, null)).toEqual([0, 80]);
  });

  it('IV at a delta interpolates; the 25-delta RR and BF in vol points', () => {
    const calls = [
      { delta: 0.2, iv: 0.45 },
      { delta: 0.3, iv: 0.46 },
    ];
    const puts = [
      { delta: -0.3, iv: 0.47 },
      { delta: -0.2, iv: 0.48 },
    ];
    expect(ivAtDelta(calls, 0.25)).toBeCloseTo(0.455, 9);
    expect(ivAtDelta(calls, 0.5)).toBeNull();
    const { rr, bf } = riskReversal(calls, puts, 0.463);
    expect(rr).toBeCloseTo(-2, 9);
    expect(bf).toBeCloseTo(0.2, 9);
  });
});

describe('the ATM has a dead band', () => {
  const p = (v: string) => v as PublishedDecimal;
  const strikes = ['1000', '1010', '1020'].map(p);
  it('F oscillating around the 1,005 midpoint keeps the ATM; past 10% of the step it moves', () => {
    let held: PublishedDecimal | null = null;
    const seen: number[] = [];
    for (const f of ['1004.9', '1005.2', '1004.95', '1005.1', '1005.0', '1005.2']) {
      const at = atmWithBand(strikes, p(f), held);
      held = strikes[at] ?? null;
      seen.push(at);
    }
    expect(seen).toEqual([0, 0, 0, 0, 0, 0]);
    // 1,006.01 is 1.01 past the midpoint: more than 10% of the 10 step.
    expect(atmWithBand(strikes, p('1006.01'), p('1000'))).toBe(1);
    expect(atmWithBand(strikes, p('1005.9'), p('1000'))).toBe(0);
    // Back down: held at 1010 until below 1004.
    expect(atmWithBand(strikes, p('1004.5'), p('1010'))).toBe(1);
    expect(atmWithBand(strikes, p('1003.9'), p('1010'))).toBe(0);
    // No previous ATM, or a jump of more than one strike: the exact one.
    expect(atmWithBand(strikes, p('1005.2'), null)).toBe(1);
    expect(atmWithBand(strikes, p('1019'), p('1000'))).toBe(2);
  });
});
