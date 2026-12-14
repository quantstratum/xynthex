// XM8-14 (review finding 4): a mark repeated for an open interest change
// updates the open interest and adds no point to the mark history.
import { describe, expect, it } from 'vitest';
import { MarketClient } from '../src/client/market';
import { definition, FakeNet, FakeTimers, released } from './fake';

describe('an open interest only mark', () => {
  it('moves the open interest, not the mark series', () => {
    const net = new FakeNet();
    const client = new MarketClient({
      url: 'u',
      token: 't',
      socket: net.factory,
      timers: new FakeTimers(),
    });
    client.start();
    const s = net.last();
    s.open();
    s.emit({
      type: 'welcome',
      protocol: 1,
      feed: 1,
      heartbeatMs: 1000,
      account: 7,
      runId: 'r',
      cashDecimals: 6,
      xyzQuantum: '0.001',
    });
    client.watch('all');
    s.emit({ type: 'definitionsEnd', id: (s.sent[1] as { id: number }).id, defSeq: '0' });
    s.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
    const mark = (seq: number, instSeq: string, eventT: string, value: string, oi: string) => ({
      type: 'mark',
      ...released(seq),
      instrument: 42,
      instSeq,
      eventT,
      value,
      openInterest: oi,
    });
    s.emit(mark(2, '1', '10', '100', '0'));
    s.emit(mark(3, '2', '10', '100', '3'));
    s.emit(mark(4, '3', '20', '101', '3'));
    const store = client.store;
    expect(store.openInterest(42)).toBe(3n);
    expect(store.markHistory(42).map((p) => p.t)).toEqual([10n, 20n]);
  });
});
