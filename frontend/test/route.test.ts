import { describe, expect, it } from 'vitest';
import { readRoute, writeRoute } from '../src/ui/selection';
import { formatDaysTo, formatExpiryShort, formatTimeLeft } from '../src/units';

describe('the screen in the hash', () => {
  it('reads and writes the instrument and the screen', () => {
    expect(readRoute('#s=XYZ-20270105-1000-C&v=chain')).toEqual({
      symbol: 'XYZ-20270105-1000-C',
      id: null,
      screen: 'chain',
    });
    expect(readRoute('#v=portfolio')).toEqual({ symbol: null, id: null, screen: 'portfolio' });
    expect(readRoute('#s=XYZ-PERP')).toEqual({ symbol: 'XYZ-PERP', id: null, screen: 'trade' });
    expect(readRoute('#v=nope')).toEqual({ symbol: null, id: null, screen: 'trade' });
    const r = (symbol: string | null, id: number | null, screen: 'trade' | 'chain' | 'portfolio') =>
      writeRoute({ symbol, id, screen });
    expect(r('XYZ-20270105-1000-C', null, 'chain')).toBe('#s=XYZ-20270105-1000-C&v=chain');
    expect(r('XYZ-PERP', null, 'trade')).toBe('#s=XYZ-PERP');
    expect(r(null, null, 'portfolio')).toBe('#v=portfolio');
    // A symbol round-trips whatever it holds; a bad escape or a space is no symbol.
    expect(readRoute(r('A&B=C', null, 'trade')).symbol).toBe('A&B=C');
    expect(readRoute('#s=%E0%A4%A').symbol).toBeNull();
    expect(readRoute('#s=A%20B').symbol).toBeNull();
  });

  it('still reads an old #i= link (an id of the run the page sees first), but a symbol wins', () => {
    expect(readRoute('#i=43&v=chain')).toEqual({ symbol: null, id: 43, screen: 'chain' });
    expect(readRoute('#i=7')).toEqual({ symbol: null, id: 7, screen: 'trade' });
    expect(readRoute('#i=45&s=XYZ-PERP')).toEqual({
      symbol: 'XYZ-PERP',
      id: null,
      screen: 'trade',
    });
    // Unresolved, it is written back as it came (a screen change keeps it).
    expect(writeRoute({ symbol: null, id: 43, screen: 'portfolio' })).toBe('#i=43&v=portfolio');
  });

  it('a logout drops the route: the next session starts clean (QA 29)', async () => {
    const { clearRoute } = await import('../src/ui/selection');
    const calls: string[] = [];
    clearRoute(
      {
        replaceState: (_d: unknown, _t: string, url?: string | URL | null) => {
          calls.push(String(url));
        },
      },
      { pathname: '/app', search: '?x=1' },
    );
    expect(calls).toEqual(['/app?x=1']);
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
