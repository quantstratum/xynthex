import { describe, expect, it } from 'vitest';
import { black76, derive, impliedVol, normCdf } from '../src/store/black76';
import { exactInt, exact, publishedFromWire } from '../src/units';

// Reference values computed with the exact erf (Python math.erf).
const vectors = [
  {
    f: 100,
    k: 100,
    t: 1,
    vol: 0.2,
    call: true,
    price: 7.9655674554,
    delta: 0.5398278373,
    gamma: 0.0198476274,
    vega: 0.3969525475,
    theta: -0.0108754123,
  },
  {
    f: 100,
    k: 110,
    t: 0.5,
    vol: 0.3,
    call: false,
    price: 14.7456838135,
    delta: -0.6342874616,
    gamma: 0.0177305541,
    vega: 0.265958312,
    theta: -0.0218595873,
  },
  {
    f: 1004.12,
    k: 1000,
    t: 24.9 / 365,
    vol: 0.463,
    call: true,
    price: 50.4019390709,
    delta: 0.5376298366,
    gamma: 0.0032707888,
    vega: 1.0416245557,
    theta: -0.9684180107,
  },
  {
    f: 20,
    k: 20,
    t: 1 / 3,
    vol: 0.25,
    call: true,
    price: 1.1506482517,
    delta: 0.5287662063,
    gamma: 0.1378382382,
    vega: 0.0459460794,
    theta: -0.0047204876,
  },
];

const NS_YEAR = 365n * 86_400n * 1_000_000_000n;

describe('Black-76', () => {
  it('the normal CDF is within 1e-14', () => {
    expect(normCdf(0)).toBeCloseTo(0.5, 13);
    expect(normCdf(1.96)).toBeCloseTo(0.9750021048517795, 13);
    expect(normCdf(-1)).toBeCloseTo(0.15865525393145707, 13);
    expect(normCdf(-8)).toBeCloseTo(6.22096057427178e-16, 20);
  });

  it('prices the reference vectors', () => {
    for (const v of vectors) expect(black76(v.f, v.k, v.t, v.vol, v.call)).toBeCloseTo(v.price, 9);
  });

  it('gives the greeks of the reference vectors', () => {
    for (const v of vectors) {
      const d = derive(
        exact(publishedFromWire(String(v.f))),
        exact(publishedFromWire(String(v.k))),
        exact(publishedFromWire(String(v.price))),
        BigInt(Math.round(v.t * 365 * 86400)) * 1_000_000_000n,
        v.call,
      );
      expect(d?.iv).toBeCloseTo(v.vol, 6);
      expect(d?.delta).toBeCloseTo(v.delta, 6);
      expect(d?.gamma).toBeCloseTo(v.gamma, 6);
      expect(d?.vega).toBeCloseTo(v.vega, 6);
      expect(d?.theta).toBeCloseTo(v.theta, 6);
    }
  });

  it('inverts the price to the volatility and gives the greeks', () => {
    for (const v of vectors) {
      expect(impliedVol(v, v.price)).toBeCloseTo(v.vol, 7);
    }
    const d = derive(
      exact(publishedFromWire('100')),
      exact(publishedFromWire('110')),
      exact(publishedFromWire('14.7456838135')),
      NS_YEAR / 2n,
      false,
    );
    expect(d?.iv).toBeCloseTo(0.3, 5);
    expect(d?.delta).toBeCloseTo(-0.6342874616, 5);
    expect(d?.gamma).toBeCloseTo(0.0177305541, 5);
    expect(d?.vega).toBeCloseTo(0.265958312, 5);
    expect(d?.theta).toBeCloseTo(-0.0218595873, 5);
  });

  it('has no volatility outside the no-arbitrage bounds or at expiry', () => {
    const f = { f: 100, k: 90, t: 1, call: true };
    expect(impliedVol(f, 9.99)).toBeNull(); // under intrinsic 10
    expect(impliedVol(f, 100)).toBeNull(); // at the forward
    expect(derive(exactInt(100n), exactInt(100n), exactInt(5n), 0n, true)).toBeNull();
  });
});
