import { describe, expect, it } from 'vitest';
import { KEPT_CHAIN_UNWATCHED, KEPT_UNWATCHED, MarketClient } from '../src/client/market';
import { FakeNet, FakeTimers, released } from './fake';

describe('instrument watches are counted (the chain and the selection overlap)', () => {
  it('one view unwatching does not drop the book another still shows', () => {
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
    client.watchInstrument(42); // the selection
    client.watchInstrument(42); // the chain
    expect(s.sent.filter((m) => (m as { type: string }).type === 'subscribe').length).toBe(1);
    s.emit({
      type: 'bookSnapshot',
      ...released(1),
      instrument: 42,
      instSeq: '1',
      part: 0,
      lastPart: true,
      levels: [],
    });
    client.unwatchInstrument(42); // the chain unmounts
    expect(client.store.instrumentState(42)).toBe('live');
    client.unwatchInstrument(42); // the selection changes
    // Kept among the last few unwatched; dropped once more are left behind.
    expect(client.store.instrumentState(42)).toBe('live');
    for (let k = 0; k < KEPT_UNWATCHED; k++) {
      client.watchInstrument(100 + k);
      client.unwatchInstrument(100 + k);
    }
    expect(client.store.instrumentState(42)).toBe('idle');
    expect(s.sent.filter((m) => (m as { type: string }).type === 'unsubscribe').length).toBe(1);
  });
});

describe('chain rows never evict a primary instrument', () => {
  function open() {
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
    const dropped = () =>
      s.sent
        .filter((m) => (m as { type: string }).type === 'unsubscribe')
        .flatMap((m) => (m as { instruments: number[] }).instruments);
    return { client, s, dropped };
  }
  const chain = Array.from({ length: 26 }, (_, k) => 200 + k);

  it('the perpetual, then an option with a chain of 26, then back: its trades and last price stay', () => {
    const { client, s, dropped } = open();
    client.watchInstrument(42); // the perpetual, selected
    s.emit({
      type: 'bookSnapshot',
      ...released(1),
      instrument: 42,
      instSeq: '1',
      part: 0,
      lastPart: true,
      levels: [],
    });
    s.emit({
      type: 'trade',
      ...released(2),
      instrument: 42,
      instSeq: '2',
      eventT: '1806048000000000000',
      tradeId: '1',
      price: '3000',
      qty: '5',
      takerSide: 'bid',
    });
    expect(client.store.trades(42).length).toBe(1);
    // Select the option: the app unwatches the perpetual, the chain watches 26 rows.
    client.watchInstrument(100);
    client.unwatchInstrument(42);
    for (const id of chain) client.watchInstrument(id, 'chain');
    // Back to the perpetual: the chain unmounts, the option is left.
    for (const id of chain) client.unwatchInstrument(id);
    client.watchInstrument(42);
    client.unwatchInstrument(100);
    expect(dropped()).not.toContain(42);
    expect(client.store.instrumentState(42)).toBe('live');
    expect(client.store.trades(42).map((t) => t.tradeId)).toEqual([1n]);
  });

  it('evicts the oldest chain rows past their own bound, and the oldest primary past its own', () => {
    const { client, dropped } = open();
    for (const id of chain) client.watchInstrument(id, 'chain');
    for (const id of chain) client.unwatchInstrument(id);
    // Only chain rows go, oldest first; the newest KEPT_CHAIN_UNWATCHED stay.
    expect(dropped()).toEqual(chain.slice(0, chain.length - KEPT_CHAIN_UNWATCHED));
    const primaries = [1, 2, 3, 4, 5];
    for (const id of primaries) {
      client.watchInstrument(id);
      client.unwatchInstrument(id);
    }
    const after = dropped().slice(chain.length - KEPT_CHAIN_UNWATCHED);
    expect(after).toEqual(primaries.slice(0, primaries.length - KEPT_UNWATCHED));
    // An instrument that was both a chain row and selected lingers as primary.
    client.watchInstrument(300, 'chain');
    client.watchInstrument(300);
    client.unwatchInstrument(300);
    client.unwatchInstrument(300);
    for (const id of [400, 401, 402, 403, 404, 405, 406, 407, 408]) {
      client.watchInstrument(id, 'chain');
      client.unwatchInstrument(id);
    }
    expect(dropped()).not.toContain(300);
  });
});
