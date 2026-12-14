// The state findings of the !95 review (F1, F2), one test each.
import { describe, expect, it } from 'vitest';
import { MarketClient, KEPT_UNWATCHED } from '../src/client/market';
import { compareInstruments, type Instrument } from '../src/store/market';
import { definition, FakeNet, FakeTimers, released, type FakeSocket } from './fake';

const welcome = (runId = 'r') => ({
  type: 'welcome',
  protocol: 1,
  feed: 1,
  heartbeatMs: 1000,
  account: 7,
  runId,
  cashDecimals: 6,
  xyzQuantum: '0.001',
});
const lvl = (side: string, price: number, qty: number) => ({
  side,
  price: String(price),
  qty: String(qty),
});
const part = (instSeq: number, n: number, last: boolean, levels: object[] = []) => ({
  type: 'bookSnapshot',
  ...released(5),
  instrument: 42,
  instSeq: String(instSeq),
  part: n,
  lastPart: last,
  levels,
});

function setup() {
  const net = new FakeNet();
  const timers = new FakeTimers();
  const client = new MarketClient({ url: 'u', token: 't', socket: net.factory, timers });
  client.start();
  const s = net.last();
  s.open();
  s.emit(welcome());
  return { net, timers, client, store: client.store, s };
}

const lastSent = (s: FakeSocket) =>
  s.sent[s.sent.length - 1] as { type: string; id: number; scope: string };

describe('F1: no state is shown live that is not', () => {
  it('a snapshot part out of order is discarded and the instrument resyncs', () => {
    const { client, store, s } = setup();
    client.watchInstrument(42);
    s.emit(part(7, 0, false, [lvl('bid', 1, 1)]));
    const before = s.sent.length;
    s.emit(part(7, 2, true, [lvl('ask', 2, 1)])); // part 1 missing
    expect(store.instrumentState(42)).toBe('syncing');
    expect(store.book(42)).toBeUndefined();
    expect(s.sent.length).toBe(before + 1);
    expect(lastSent(s).scope).toBe('instruments');
  });

  it('parts of two snapshots (two instSeq) are not mixed', () => {
    const { client, store, s } = setup();
    client.watchInstrument(42);
    s.emit(part(7, 0, false, [lvl('bid', 1, 1)]));
    s.emit(part(9, 1, true, [lvl('ask', 2, 1)]));
    expect(store.instrumentState(42)).toBe('syncing');
    expect(store.book(42)).toBeUndefined();
  });

  it('an unwatched instrument leaves live and drops its book', () => {
    const { client, store, s } = setup();
    client.watchInstrument(42);
    s.emit(part(7, 0, true, [lvl('bid', 1, 1)]));
    expect(store.instrumentState(42)).toBe('live');
    client.unwatchInstrument(42);
    // Kept among the last few unwatched; dropped once more are left behind.
    for (let k = 0; k < KEPT_UNWATCHED; k++) {
      client.watchInstrument(100 + k);
      client.unwatchInstrument(100 + k);
    }
    expect(store.instrumentState(42)).toBe('idle');
    expect(store.book(42)).toBeUndefined();
    s.emit({
      type: 'bookDelta',
      ...released(6),
      instrument: 42,
      instSeq: '8',
      levels: [lvl('bid', 1, 2)],
    });
    expect(store.book(42)).toBeUndefined();
  });

  it('a welcome from another run resets the store', () => {
    const { net, timers, client, store, s } = setup();
    client.watch('definitions');
    s.emit({ type: 'definitionsEnd', id: (s.sent[1] as { id: number }).id, defSeq: '0' });
    s.emit(definition(1, 'XYZ-USDC', 'Spot', 1));
    expect(store.instrumentList().length).toBe(1);
    s.drop();
    timers.advance(30_000);
    net.last().open();
    net.last().emit(welcome('another-run'));
    expect(store.instrumentList().length).toBe(0);
    expect(store.definitionsState()).toBe('syncing');
  });

  it('a status at or below the held defSeq is dropped; a re-sent definition applies', () => {
    const { client, store, s } = setup();
    client.watch('definitions');
    s.emit({ type: 'definitionsEnd', id: (s.sent[1] as { id: number }).id, defSeq: '5' });
    s.emit(definition(1, 'XYZ-USDC', 'Spot', 6));
    s.emit({
      type: 'instrumentStatus',
      ...released(2),
      defSeq: '6',
      eventT: '2',
      instrument: 1,
      status: 'Halted',
    });
    expect(store.instrument(1)?.status).toBe('Active');
    s.emit(definition(1, 'XYZ-USDC', 'Spot', 6, { maxQty: '7' })); // re-sent at its own defSeq
    expect(store.instrument(1)?.maxQty).toBe(7n);
    expect(store.definitionsState()).toBe('live');
  });

  it('the reference stream has its own state: idle, syncing, live, resync on a gap', () => {
    const { client, store, s } = setup();
    expect(store.referenceState()).toBe('idle');
    client.watch('reference');
    expect(store.referenceState()).toBe('syncing');
    s.emit({
      type: 'refSnapshot',
      ...released(1),
      refSeq: '3',
      index: null,
      forwards: [],
      fixings: [],
    });
    expect(store.referenceState()).toBe('live');
    s.emit({
      type: 'indexValue',
      ...released(2),
      refSeq: '4',
      eventT: '2',
      value: '1.0',
      stale: false,
    });
    expect(store.indexValue()?.value).toBe('1.0');
    s.emit({
      type: 'indexValue',
      ...released(3),
      refSeq: '6',
      eventT: '3',
      value: '2.0',
      stale: false,
    });
    expect(store.referenceState()).toBe('syncing');
    expect(lastSent(s).scope).toBe('reference');
  });
});

describe('F2: no silent fault', () => {
  it('the backoff resets only after a healthy period; the last fault is kept', () => {
    const { net, timers, client } = setup();
    net.last().emit({ type: 'bookDelta', instrument: 42 }); // undecodable
    expect(client.lastFault()).toMatch(/undecodable/);
    const conn = (client as unknown as { connection: { attempt: number } }).connection;
    for (let i = 0; i < 3; i++) {
      timers.advance(30_000);
      net.last().open();
      net.last().emit(welcome());
      net.last().drop(); // welcomed, then broke at once
    }
    expect(conn.attempt).toBeGreaterThan(1);
    timers.advance(30_000);
    net.last().open();
    net.last().emit(welcome());
    net.last().emit({ type: 'heartbeat', ...released(1) });
    timers.advance(2_000);
    net.last().emit({ type: 'heartbeat', ...released(1) });
    timers.advance(2_000);
    net.last().emit({ type: 'heartbeat', ...released(1) });
    timers.advance(2_000);
    net.last().emit({ type: 'heartbeat', ...released(1) });
    timers.advance(2_000);
    net.last().emit({ type: 'heartbeat', ...released(1) });
    timers.advance(2_100);
    expect(conn.attempt).toBe(0);
    expect(client.lastFault()).toBeNull();
  });

  it('a refused subscription is reported and the instrument shows an error', () => {
    const { client, store, s } = setup();
    client.watchInstrument(99);
    const id = lastSent(s).id;
    s.emit({ type: 'error', reason: 'UnknownInstrument', id });
    expect(store.instrumentState(99)).toBe('error');
    expect(store.instrumentError(99)).toBe('UnknownInstrument');
    expect(client.refusals()).toEqual([
      { scope: 'instruments', instruments: [99], reason: 'UnknownInstrument' },
    ]);
  });

  it('runEnded is shown, and the client picks up the next run when the server goes', () => {
    const { net, timers, client, store, s } = setup();
    s.emit({ type: 'runEnded', feedSeq: '9' });
    expect(store.runEnded()).toBe(true);
    expect(client.fatal()).toBeNull();
    expect(net.sockets.length).toBe(1);
    // The server goes; the next run is not up yet: the retries back off.
    s.drop();
    timers.advance(30_000);
    expect(net.sockets.length).toBe(2);
    net.last().drop();
    timers.advance(30_000);
    expect(net.sockets.length).toBe(3);
    // The next run welcomes with another runId: the store starts afresh.
    const next = net.last();
    next.open();
    next.emit(welcome('r2'));
    expect(store.runEnded()).toBe(false);
    expect(client.welcomeMessage()?.runId).toBe('r2');
  });

  it('an open socket with no welcome times out, is kept as a fault, and reconnects', () => {
    const net = new FakeNet();
    const timers = new FakeTimers();
    const client = new MarketClient({ url: 'u', token: 't', socket: net.factory, timers });
    client.start();
    net.last().open();
    timers.advance(10_000);
    expect(client.lastFault()).toBe('no welcome');
    timers.advance(30_000);
    expect(net.sockets.length).toBe(2);
  });

  it('watch(scope) is idempotent (StrictMode runs effects twice)', () => {
    const { client, s } = setup();
    client.watch('definitions');
    client.watch('definitions');
    expect(s.sent.filter((m) => (m as { type: string }).type === 'subscribe').length).toBe(1);
  });

  it('an unknown side fails the instrument visibly, not the connection', () => {
    const { client, store, s } = setup();
    client.watchInstrument(42);
    s.emit(part(7, 0, true, []));
    s.emit({
      type: 'bookDelta',
      ...released(6),
      instrument: 42,
      instSeq: '8',
      levels: [lvl('mid', 1, 1)],
    });
    expect(store.instrumentState(42)).toBe('error');
    expect(store.instrumentError(42)).toBe('unknown side mid');
    expect(store.connectionState()).toBe('open');
  });
});

describe('F5: compareInstruments is a total order', () => {
  const base = definition(0, 'x', 'Spot', 1) as unknown as Instrument;
  const mk = (id: number, extra: object): Instrument => ({
    ...base,
    id,
    kind: 'Option',
    expiry: 1n,
    strike: '10' as Instrument['strike'],
    putCall: 'Call',
    status: 'Active',
    ...extra,
  });
  it('is antisymmetric and transitive with unknown kinds and put/call', () => {
    const xs = [
      mk(1, {}),
      mk(2, { putCall: 'Put' }),
      mk(3, { putCall: { unknown: 'Straddle' } }),
      mk(4, { kind: { unknown: 'Swap' } }),
      mk(5, { kind: { unknown: 'Swap' }, putCall: { unknown: 'Q' } }),
      mk(6, { strike: '10.0' }),
    ];
    for (const a of xs)
      for (const b of xs) {
        expect(Math.sign(compareInstruments(a, b)) === -Math.sign(compareInstruments(b, a))).toBe(
          true,
        );
        for (const c of xs) {
          if (compareInstruments(a, b) < 0 && compareInstruments(b, c) < 0) {
            expect(compareInstruments(a, c)).toBeLessThan(0);
          }
        }
      }
  });
});

describe('!95 re-review N1 to N4', () => {
  it('N1: a complete snapshot clears an error; no automatic resubscription', () => {
    const { client, store, s } = setup();
    client.watchInstrument(42);
    s.emit(part(7, 0, true, []));
    const before = s.sent.length;
    s.emit({
      type: 'bookDelta',
      ...released(6),
      instrument: 42,
      instSeq: '8',
      levels: [lvl('mid', 1, 1)],
    });
    expect(store.instrumentState(42)).toBe('error');
    expect(s.sent.length).toBe(before); // no automatic resubscription
    s.emit(part(9, 0, true, [lvl('bid', 1, 1)]));
    expect(store.instrumentState(42)).toBe('live');
    expect(store.instrumentError(42)).toBeNull();
    s.emit(part(10, 0, true, [lvl('mid', 1, 1)])); // the bad level again: fails again
    expect(store.instrumentState(42)).toBe('error');
  });

  it('N3: under all, unwatching an instrument keeps it streaming', () => {
    const { client, store, s } = setup();
    client.watch('all');
    s.emit({ type: 'definitionsEnd', id: (s.sent[1] as { id: number }).id, defSeq: '0' });
    s.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
    expect(store.instrumentState(42)).toBe('live');
    client.watchInstrument(42);
    s.emit(part(3, 0, true, [lvl('bid', 1, 1)]));
    client.unwatchInstrument(42);
    expect(store.instrumentState(42)).toBe('live');
    expect(store.book(42)?.bids.length).toBe(1);
  });

  it('N4: the kept fault is bounded, and clearing it notifies the views', () => {
    const { net, timers, client, store } = setup();
    net.last().emit({ type: 'bookDelta', instrument: 42, junk: 'x'.repeat(200_000) });
    net.last().emit({ type: 'mark', ...released(1), instrument: 'x'.repeat(200_000) });
    timers.advance(30_000);
    net.last().open();
    net.last().emit({ type: 'mark', ...released(1), instrument: 'y'.repeat(200_000) });
    expect((client.lastFault() ?? '').length).toBeLessThanOrEqual(201);
    let seen = 0;
    store.subscribe('connection', () => seen++);
    timers.advance(30_000);
    net.last().open();
    net.last().emit(welcome());
    for (let i = 0; i < 6; i++) {
      timers.advance(2_000);
      net.last().emit({ type: 'heartbeat', ...released(1) });
    }
    expect(client.lastFault()).toBeNull();
    expect(seen).toBeGreaterThan(0);
  });

  it('a duplicate old definition cannot move a status back', () => {
    const { client, store, s } = setup();
    client.watch('definitions');
    s.emit({ type: 'definitionsEnd', id: (s.sent[1] as { id: number }).id, defSeq: '0' });
    s.emit(definition(1, 'XYZ-20270326', 'Future', 1));
    s.emit({
      type: 'instrumentStatus',
      ...released(2),
      defSeq: '2',
      eventT: '2',
      instrument: 1,
      status: 'Settling',
    });
    s.emit({
      type: 'instrumentStatus',
      ...released(3),
      defSeq: '3',
      eventT: '3',
      instrument: 1,
      status: 'Expired',
    });
    s.emit(definition(1, 'XYZ-20270326', 'Future', 1));
    expect(store.instrument(1)?.status).toBe('Expired');
  });
});

describe('!95 re-check P1', () => {
  it('after a reconnect the re-sent list is authoritative, even at an older defSeq', () => {
    const { net, timers, client, store, s } = setup();
    client.watch('definitions');
    s.emit({ type: 'definitionsEnd', id: (s.sent[1] as { id: number }).id, defSeq: '0' });
    s.emit(definition(1, 'XYZ-20270326', 'Future', 1));
    s.emit({
      type: 'instrumentStatus',
      ...released(2),
      defSeq: '2',
      eventT: '2',
      instrument: 1,
      status: 'Settling',
    });
    s.drop();
    timers.advance(30_000);
    const t = net.last();
    t.open();
    t.emit(welcome());
    const id = (t.sent.find((m) => (m as { type: string }).type === 'subscribe') as { id: number })
      .id;
    t.emit(definition(1, 'XYZ-20270326', 'Future', 1, { status: 'Expired' }));
    t.emit({ type: 'definitionsEnd', id, defSeq: '3' });
    expect(store.instrument(1)?.status).toBe('Expired');
    expect(store.definitionsState()).toBe('live');
  });
});
