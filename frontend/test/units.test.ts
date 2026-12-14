import { describe, expect, it } from 'vitest';
import {
  compareDecimal,
  formatPrice,
  formatQuanta,
  formatQuantity,
  parsePrice,
  parseQuantity,
  publishedFromWire,
  quantaFromWire,
  ticksFromWire,
  lotsFromWire,
  UnitsError,
  type PublishedDecimal,
} from '../src/units';

const d = (s: string) => publishedFromWire(s);

describe('units: the one conversion site', () => {
  it('formats a collateral amount with the welcome cash decimals', () => {
    expect(formatQuanta(quantaFromWire('123456789'), 6)).toBe('123.456789');
  });

  it('formats ticks times tick with the tick scale, exactly', () => {
    expect(formatPrice(ticksFromWire('3001'), d('0.5'))).toBe('1500.5');
    expect(formatPrice(ticksFromWire('3000'), d('0.5'))).toBe('1500.0');
    expect(formatPrice(ticksFromWire('7'), d('0.01'))).toBe('0.07');
    expect(formatPrice(ticksFromWire('3'), d('25'))).toBe('75');
  });

  it('keeps u128 ticks exact far above 2^53 and 2^96', () => {
    const max = ticksFromWire('340282366920938463463374607431768211455');
    expect(formatPrice(max, d('0.01'))).toBe('3402823669209384634633746074317682114.55');
  });

  it('formats lots and signed positions', () => {
    expect(formatQuantity(lotsFromWire('5'), d('0.01'))).toBe('0.05');
    expect(formatQuanta(quantaFromWire('-1234567'), 6)).toBe('-1.234567');
    expect(formatQuanta(quantaFromWire('5'), 6)).toBe('0.000005');
  });

  it('parses ticket text to whole ticks and lots, and refuses the rest', () => {
    expect(parsePrice('1500.5', d('0.5'))).toBe(3001n);
    expect(parsePrice(' 1500 ', d('0.5'))).toBe(3000n);
    expect(parseQuantity('0.05', d('0.01'))).toBe(5n);
    expect(() => parsePrice('1500.25', d('0.5'))).toThrow(UnitsError);
    expect(() => parseQuantity('0.005', d('0.01'))).toThrow(UnitsError);
    expect(() => parsePrice('0', d('0.5'))).toThrow(UnitsError);
    expect(() => parsePrice('1e3', d('0.5'))).toThrow(UnitsError);
    expect(() => parsePrice('-1', d('0.5'))).toThrow(UnitsError);
  });

  it('round trips: parse then format gives the tick scale form', () => {
    for (const [text, tick] of [
      ['0.07', '0.01'],
      ['1500.5', '0.5'],
      ['123456789012345678901234567890.25', '0.25'],
    ] as const) {
      expect(formatPrice(parsePrice(text, d(tick)), d(tick))).toBe(text);
    }
  });

  it('keeps published values as published', () => {
    const v: PublishedDecimal = d('1500.123400');
    expect(v).toBe('1500.123400');
    expect(() => d('1.5e3')).toThrow(UnitsError);
  });

  it('orders decimals exactly', () => {
    expect(compareDecimal(d('1500'), d('1500.0'))).toBe(0);
    expect(compareDecimal(d('999.99'), d('1000'))).toBe(-1);
    expect(compareDecimal(d('10000000000000000000000.1'), d('10000000000000000000000'))).toBe(1);
  });

  it('refuses wire values out of range', () => {
    expect(() => lotsFromWire('18446744073709551616')).toThrow(UnitsError);
    expect(() => ticksFromWire('340282366920938463463374607431768211456')).toThrow(UnitsError);
    expect(() => ticksFromWire('-1')).toThrow(UnitsError);
  });
});

describe('time display', () => {
  it('formats simulated time in UTC from bigint ns', async () => {
    const { formatSimTime } = await import('../src/units');
    expect(formatSimTime(0n)).toBe('1970-01-01 00:00:00.000');
    // 2027-03-26 08:00:00.123 UTC
    expect(formatSimTime(1_806_048_000_123_000_000n)).toBe('2027-03-26 08:00:00.123');
    expect(formatSimTime(951_782_400_000_000_000n)).toBe('2000-02-29 00:00:00.000');
  });

  it('formats the wall lag in rounded ms, and seconds from 1000 ms', async () => {
    const { formatLagMs } = await import('../src/units');
    expect(formatLagMs(2_500_000n)).toBe('3 ms');
    expect(formatLagMs(61_234_567_890n)).toBe('61.23 s');
    expect(() => formatLagMs(-1n)).toThrow();
  });
});
