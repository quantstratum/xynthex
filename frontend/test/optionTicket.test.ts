import { describe, expect, it } from 'vitest';
import type { Instrument } from '../src/store/market';
import { optionPreview, optionShortName } from '../src/store/optionTicket';
import { formatExact, publishedFromWire } from '../src/units';

const opt = (putCall: 'Call' | 'Put') =>
  ({
    id: 1,
    symbol: `XYZ-20270129-1000-${putCall[0] ?? ''}`,
    kind: 'Option',
    putCall,
    strike: publishedFromWire('1000'),
    tick: publishedFromWire('0.5'),
    lot: publishedFromWire('0.01'),
    contractSize: publishedFromWire('1'),
  }) as unknown as Instrument;

describe('the option ticket', () => {
  it('a long call: premium, max loss the premium, break-even strike plus price', () => {
    // 51.00 = 102 ticks of 0.5; 1.00 contracts = 100 lots of 0.01.
    const p = optionPreview(opt('Call'), 'buy', 102n, 100n);
    expect(formatExact(p.premium, 2)).toBe('51.00');
    expect(p.maxLoss && formatExact(p.maxLoss, 2)).toBe('51.00');
    expect(formatExact(p.breakEven, 2)).toBe('1051.00');
  });

  it('a short call is unbounded; a short put loses strike less premium', () => {
    expect(optionPreview(opt('Call'), 'sell', 102n, 100n).maxLoss).toBeNull();
    const p = optionPreview(opt('Put'), 'sell', 94n, 200n);
    expect(formatExact(p.premium, 2)).toBe('94.00');
    expect(p.maxLoss && formatExact(p.maxLoss, 2)).toBe('1906.00');
    expect(formatExact(p.breakEven, 2)).toBe('953.00');
  });

  it('names the contract shortly', () => {
    expect(optionShortName('XYZ-20270129-1000-C')).toBe('1000-C');
  });
});
