import { describe, expect, it } from 'vitest';
import { MarketClient } from '../src/client/market';
import { SERIES_KEPT } from '../src/store/market';
import { definition, FakeNet, FakeTimers, released } from './fake';

describe('series and reference state', () => {
  it('keeps a bounded mark series and the last funding and forward', () => {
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
      account: null,
      runId: 'r',
      cashDecimals: 6,
      xyzQuantum: '0.001',
    });
    client.watch('all');
    client.watch('reference');
    s.emit({ type: 'definitionsEnd', id: (s.sent[1] as { id: number }).id, defSeq: '0' });
    s.emit({
      type: 'refSnapshot',
      ...released(1),
      refSeq: '1',
      index: null,
      forwards: [],
      fixings: [],
    });
    s.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
    for (let i = 1; i <= SERIES_KEPT + 10; i++) {
      s.emit({
        type: 'mark',
        ...released(i + 1),
        instrument: 42,
        instSeq: String(i),
        eventT: String(i),
        value: `${i}.0`,
      });
    }
    const marks = client.store.markHistory(42);
    expect(marks.length).toBe(SERIES_KEPT);
    expect(marks[0]?.t).toBe(11n);
    s.emit({
      type: 'optionForward',
      ...released(9999),
      refSeq: '2',
      eventT: '5',
      expiry: '77',
      value: '1501.000000',
    });
    expect(client.store.forward(77n)?.value).toBe('1501.000000');
    s.emit({ type: 'runEnded', feedSeq: '9999' });
    expect(client.store.runEnded()).toBe(true);
  });
});
