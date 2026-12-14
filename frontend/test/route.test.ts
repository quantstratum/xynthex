import { describe, expect, it } from 'vitest';
import { readRoute, writeRoute } from '../src/ui/selection';
import { formatDaysTo, formatExpiryShort, formatTimeLeft } from '../src/units';

describe('the screen in the hash', () => {
  it('reads and writes the instrument and the screen', () => {
    expect(readRoute('#i=43&v=chain')).toEqual({ id: 43, screen: 'chain' });
    expect(readRoute('#v=portfolio')).toEqual({ id: null, screen: 'portfolio' });
    expect(readRoute('#i=7')).toEqual({ id: 7, screen: 'trade' });
    expect(readRoute('#v=nope')).toEqual({ id: null, screen: 'trade' });
    expect(writeRoute(43, 'chain')).toBe('#i=43&v=chain');
    expect(writeRoute(43, 'trade')).toBe('#i=43');
    expect(writeRoute(null, 'portfolio')).toBe('#v=portfolio');
  });
});

describe('expiry text', () => {
  const NS = 1_000_000_000n;
  const jan29 = 1801209600n * NS; // 2027-01-29 08:00 UTC
  it('formats the tab, the days and the time left', () => {
    expect(formatExpiryShort(jan29)).toBe('29 Jan');
    const now = jan29 - (24n * 86_400n + 22n * 3600n + 17n * 60n + 5n) * NS;
    expect(formatTimeLeft(jan29, now)).toBe('24d 22h 17m');
    expect(formatDaysTo(jan29, now)).toBe('24d');
    expect(formatTimeLeft(jan29, jan29)).toBe('expired');
  });
});

describe('the chain columns', () => {
  it('read from the outer edge: position, then the greeks in order', async () => {
    const { edgeOrder } = await import('../src/ui/OptionsChain');
    expect(edgeOrder(['delta', 'gamma', 'iv', 'position'])).toEqual([
      'position',
      'delta',
      'gamma',
      'iv',
    ]);
  });
});
