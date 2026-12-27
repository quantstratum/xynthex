import { describe, expect, it } from 'vitest';
import type { Instrument } from '../src/store/market';
import { contractBrief, optionPreview } from '../src/store/optionTicket';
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
    const at = (y: number, m: number, d: number) => BigInt(Date.UTC(y, m - 1, d, 8)) * 1_000_000n;
    const now = at(2027, 1, 5);
    const c = (kind: 'Option' | 'Future' | 'Perpetual', symbol: string, expiry: bigint) =>
      contractBrief({ kind, symbol, expiry }, now);
    expect(c('Option', 'XYZ-20270129-1000-C', at(2027, 1, 29))).toBe('29 Jan 1000-C');
    expect(c('Future', 'XYZ-20270625', at(2027, 6, 25))).toBe('25 Jun');
    expect(c('Future', 'XYZ-20280625', at(2028, 6, 25))).toBe('25 Jun 28');
    // The next calendar year, within 365 days: no year.
    expect(
      contractBrief(
        { kind: 'Future', symbol: 'XYZ-20280107', expiry: at(2028, 1, 7) },
        at(2027, 6, 1),
      ),
    ).toBe('07 Jan');
    expect(c('Perpetual', 'XYZ-PERP', 0n)).toBeNull();
  });
});
