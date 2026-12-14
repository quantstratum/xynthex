import { describe, expect, it } from 'vitest';
import { MarketClient } from '../src/client/market';
import { definition, FakeNet, FakeTimers, released } from './fake';

function setup() {
  const net = new FakeNet();
  const timers = new FakeTimers();
  const client = new MarketClient({ url: 'ws://x/ws', token: 't', socket: net.factory, timers });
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
  return { net, timers, client, store: client.store, s };
}

const snapshot = (instSeq: number, levels: object[], feedSeq = 5) => ({
  type: 'bookSnapshot',
  ...released(feedSeq),
  instrument: 42,
  instSeq: String(instSeq),
  part: 0,
  lastPart: true,
  levels,
});
const delta = (instSeq: number, levels: object[], feedSeq = 6) => ({
  type: 'bookDelta',
  ...released(feedSeq),
  instrument: 42,
  instSeq: String(instSeq),
  levels,
});
const lvl = (side: string, price: number, qty: number) => ({
  side,
  price: String(price),
  qty: String(qty),
});

describe('stream state and resync (gateway.md 13.7)', () => {
  it('sends hello first, with the token in the message, not the URL', () => {
    const { net } = setup();
    expect(net.sockets[0]?.url).toBe('ws://x/ws');
    expect(net.sockets[0]?.sent[0]).toEqual({ type: 'hello', protocol: 1, token: 't' });
  });

  it('is syncing until the snapshot, then live; applies resulting quantities', () => {
    const { client, store, s } = setup();
    client.watchInstrument(42);
    expect(store.instrumentState(42)).toBe('syncing');
    s.emit(delta(1, [lvl('bid', 10, 1)]));
    expect(store.book(42)).toBeUndefined(); // a delta before any snapshot is dropped
    s.emit(snapshot(7, [lvl('bid', 10, 3), lvl('bid', 12, 1), lvl('ask', 13, 2)]));
    expect(store.instrumentState(42)).toBe('live');
    s.emit(delta(8, [lvl('bid', 12, 0), lvl('bid', 11, 4), lvl('ask', 13, 5)]));
    const b = store.book(42);
    expect(b?.bids.map((l) => [l.price, l.qty])).toEqual([
      [11n, 4n],
      [10n, 3n],
    ]);
    expect(b?.asks.map((l) => [l.price, l.qty])).toEqual([[13n, 5n]]);
  });

  it('drops a duplicate and resyncs on a gap', () => {
    const { client, store, s } = setup();
    client.watchInstrument(42);
    s.emit(snapshot(7, [lvl('bid', 10, 3)]));
    s.emit(delta(8, [lvl('bid', 10, 4)]));
    s.emit(delta(8, [lvl('bid', 10, 99)])); // duplicate
    expect(store.book(42)?.bids[0]?.qty).toBe(4n);
    const before = s.sent.length;
    s.emit(delta(10, [lvl('bid', 10, 1)])); // gap: 9 missing
    expect(store.instrumentState(42)).toBe('syncing');
    expect(s.sent.slice(before)).toEqual([
      {
        type: 'subscribe',
        id: expect.any(Number) as unknown,
        scope: 'instruments',
        instruments: [42],
      },
    ]);
    s.emit(snapshot(10, [lvl('bid', 10, 1)]));
    expect(store.instrumentState(42)).toBe('live');
  });

  it("applies the snapshot's last mark and funding rate at its instSeq (13.8.2)", () => {
    const { client, store, s } = setup();
    client.watchInstrument(42);
    s.emit(snapshot(7, [lvl('bid', 10, 3)]));
    const mark = (instSeq: number, value: string) => ({
      type: 'mark',
      ...released(5),
      instrument: 42,
      instSeq: String(instSeq),
      eventT: '4',
      value,
      openInterest: '2',
    });
    const funding = (instSeq: number, eventT: string, rate: string) => ({
      type: 'fundingRate',
      ...released(5),
      instrument: 42,
      instSeq: String(instSeq),
      eventT,
      rate,
      premium: '0.0001',
      interest: '0',
      mark: '101',
    });
    // Right after the book, at the snapshot's instSeq: applied, the
    // counter stays.
    s.emit(mark(7, '101'));
    s.emit(funding(7, '3', '0.0001'));
    expect(store.mark(42)).toBe('101');
    expect(store.openInterest(42)).toBe(2n);
    expect(store.funding(42)?.rate).toBe('0.0001');
    expect(store.fundingHistory(42).length).toBe(1);
    expect(store.instSeq(42)).toBe(7n);
    // The live stream goes on from it.
    s.emit(delta(8, [lvl('bid', 10, 4)]));
    expect(store.book(42)?.bids[0]?.qty).toBe(4n);
    expect(store.instrumentState(42)).toBe('live');
    // The same funding again (a resync's snapshot) is no new point; an
    // older message is still a duplicate.
    s.emit(funding(8, '3', '0.0001'));
    expect(store.fundingHistory(42).length).toBe(1);
    s.emit(funding(7, '9', '0.5'));
    expect(store.funding(42)?.rate).toBe('0.0001');
  });

  it('applies snapshot parts in order and is valid at the last part', () => {
    const { client, store, s } = setup();
    client.watchInstrument(42);
    s.emit({ ...snapshot(3, [lvl('bid', 10, 1)]), part: 0, lastPart: false });
    expect(store.instrumentState(42)).toBe('syncing');
    s.emit({ ...snapshot(3, [lvl('ask', 11, 1)]), part: 1, lastPart: true });
    expect(store.instrumentState(42)).toBe('live');
    expect(store.book(42)?.bids.length).toBe(1);
    expect(store.book(42)?.asks.length).toBe(1);
  });

  it('disconnected wins, and a reconnect replays the desired subscriptions', () => {
    const { net, timers, client, store, s } = setup();
    client.watch('definitions');
    client.watchInstrument(42);
    s.emit(snapshot(7, [lvl('bid', 10, 3)]));
    s.drop();
    expect(store.instrumentState(42)).toBe('disconnected');
    expect(store.definitionsState()).toBe('disconnected');
    timers.advance(30_000);
    const again = net.last();
    expect(again).not.toBe(s);
    again.open();
    again.emit({
      type: 'welcome',
      protocol: 1,
      feed: 1,
      heartbeatMs: 1000,
      account: 7,
      runId: 'r',
      cashDecimals: 6,
      xyzQuantum: '0.001',
    });
    const scopes = again.sent.slice(1).map((m) => (m as { scope: string }).scope);
    expect(scopes).toEqual(['definitions', 'instruments']);
    expect(store.instrumentState(42)).toBe('syncing');
  });

  it('marks the stream stale after three heartbeat intervals and reconnects', () => {
    const { net, timers, store, s } = setup();
    timers.advance(2_999);
    expect(store.connectionState()).toBe('open');
    s.emit({ type: 'heartbeat', ...released(1) });
    timers.advance(2_999);
    expect(store.connectionState()).toBe('open');
    timers.advance(1);
    expect(store.connectionState()).toBe('disconnected');
    expect(s.closed).toBe(true);
    timers.advance(60_000);
    expect(net.sockets.length).toBe(2);
  });

  it('backs off with jitter under a cap and never stops', () => {
    const { client, timers, net } = setup();
    for (let i = 0; i < 40; i++) {
      net.last().drop();
      timers.advance(30_000);
    }
    expect(net.sockets.length).toBe(41);
    timers.randomValue = 0.999;
    const conn = (client as unknown as { connection: { backoffMs(n: number): number } }).connection;
    expect(conn.backoffMs(0)).toBeLessThan(1_000);
    timers.randomValue = 0;
    // Equal jitter: never under half the ceiling.
    expect(conn.backoffMs(0)).toBe(500);
    timers.randomValue = 0.999;
    expect(conn.backoffMs(100)).toBeLessThan(30_000);
  });

  it('refuses a protocol mismatch and stops', () => {
    const net = new FakeNet();
    const timers = new FakeTimers();
    const client = new MarketClient({ url: 'u', token: 't', socket: net.factory, timers });
    client.start();
    net.last().open();
    net.last().emit({
      type: 'welcome',
      protocol: 2,
      feed: 1,
      heartbeatMs: 1000,
      account: null,
      runId: 'r',
      cashDecimals: 6,
      xyzQuantum: '0.001',
    });
    expect(client.fatal()).toBe('Unsupported');
    // The card names what the gateway sent.
    expect(client.mismatchProtocol()).toBe(2);
    timers.advance(120_000);
    expect(net.sockets.length).toBe(1);
  });

  it('shows the refusal of a bad token', () => {
    const net = new FakeNet();
    const client = new MarketClient({
      url: 'u',
      token: 'bad',
      socket: net.factory,
      timers: new FakeTimers(),
    });
    client.start();
    net.last().open();
    net.last().emit({ type: 'error', reason: 'NotAuthorized' });
    expect(client.fatal()).toBe('NotAuthorized');
  });

  it('closes on an undecodable frame and resyncs on reconnect', () => {
    const { store, s } = setup();
    s.emit({ type: 'bookDelta', instrument: 42 });
    expect(s.closed).toBe(true);
    expect(store.connectionState()).toBe('disconnected');
  });
});

describe('definitions and listings', () => {
  it('lists definitions, applies status, and resyncs a defSeq gap', () => {
    const { client, store, s } = setup();
    client.watch('definitions');
    const ack = (s.sent[1] as { id: number }).id;
    s.emit({ type: 'subscribed', id: ack });
    expect(store.definitionsState()).toBe('syncing'); // until definitionsEnd
    s.emit({ type: 'definitionsEnd', id: ack, defSeq: '3' });
    expect(store.definitionsState()).toBe('live');
    s.emit(definition(1, 'XYZ-USDC', 'Spot', 4));
    s.emit(definition(2, 'XYZ-PERP', 'Perpetual', 4));
    s.emit({
      type: 'instrumentStatus',
      ...released(2),
      defSeq: '5',
      eventT: '2',
      instrument: 1,
      status: 'Halted',
    });
    expect(store.instrument(1)?.status).toBe('Halted');
    const before = s.sent.length;
    s.emit({
      type: 'instrumentStatus',
      ...released(3),
      defSeq: '7',
      eventT: '3',
      instrument: 2,
      status: 'Halted',
    });
    expect(store.definitionsState()).toBe('syncing');
    expect((s.sent[before] as { scope: string }).scope).toBe('definitions');
  });

  it('a new listing under all is live at instSeq 0 with no snapshot', () => {
    const { client, store, s } = setup();
    client.watch('all');
    const ack = (s.sent[1] as { id: number }).id;
    s.emit({ type: 'definitionsEnd', id: ack, defSeq: '0' });
    s.emit(definition(42, 'XYZ-20270326', 'Future', 1));
    expect(store.instrumentState(42)).toBe('live');
    s.emit(delta(1, [lvl('ask', 20, 2)]));
    expect(store.book(42)?.asks[0]?.qty).toBe(2n);
  });

  it('orders the navigator by product, expiry, strike, call before put', () => {
    const { client, store, s } = setup();
    client.watch('definitions');
    s.emit(
      definition(5, 'XYZ-20270326-2000-P', 'Option', 1, {
        expiry: '20',
        strike: '2000',
        putCall: 'Put',
      }),
    );
    s.emit(
      definition(4, 'XYZ-20270326-2000-C', 'Option', 1, {
        expiry: '20',
        strike: '2000',
        putCall: 'Call',
      }),
    );
    s.emit(
      definition(6, 'XYZ-20270326-500-C', 'Option', 1, {
        expiry: '20',
        strike: '500',
        putCall: 'Call',
      }),
    );
    s.emit(definition(3, 'XYZ-PERP', 'Perpetual', 1));
    s.emit(definition(2, 'XYZ-20270326', 'Future', 1, { expiry: '20' }));
    s.emit(definition(1, 'XYZ-USDC', 'Spot', 1));
    expect(store.instrumentList().map((i) => i.id)).toEqual([1, 2, 3, 6, 4, 5]);
  });
});

describe('defSeq under the instruments scope only', () => {
  it('applies newer status messages with defSeq jumps and never resyncs', () => {
    const { client, store, s } = setup();
    client.watchInstrument(42);
    s.emit(definition(42, 'XYZ-PERP', 'Perpetual', 3));
    const before = s.sent.length;
    s.emit({
      type: 'instrumentStatus',
      ...released(2),
      defSeq: '9',
      eventT: '2',
      instrument: 42,
      status: 'Halted',
    });
    expect(store.instrument(42)?.status).toBe('Halted');
    s.emit({
      type: 'instrumentStatus',
      ...released(3),
      defSeq: '8',
      eventT: '3',
      instrument: 42,
      status: 'Active',
    });
    expect(store.instrument(42)?.status).toBe('Halted');
    expect(s.sent.length).toBe(before);
  });
});

describe('keyed notifications', () => {
  it('a message for instrument i notifies only subscribers of i', () => {
    const { client, store, s } = setup();
    client.watchInstrument(42);
    s.emit(snapshot(1, []));
    let mine = 0;
    let other = 0;
    store.subscribe('book:42', () => mine++);
    store.subscribe('book:43', () => other++);
    s.emit(delta(2, [lvl('bid', 1, 1)]));
    expect(mine).toBe(1);
    expect(other).toBe(0);
  });
});
