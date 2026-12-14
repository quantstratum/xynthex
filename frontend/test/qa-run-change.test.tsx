// @vitest-environment jsdom
// QA items 11 and 12: instrument ids are run-local. After a run change the
// market client must not send the old run's ids (the gateway answers
// `UnknownInstrument`, and `Unsupported:instruments` to every unsubscribe),
// and a link must keep naming the contract it named, by symbol.
import { act, cleanup, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { KEPT_UNWATCHED, MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import { App } from '../src/ui/App';
import { definition, FakeNet, FakeSocket, FakeTimers, released } from './fake';

afterEach(() => {
  cleanup();
  history.replaceState(null, '', '#');
});

const welcome = (runId: string) => ({
  type: 'welcome',
  protocol: 1,
  feed: 1,
  heartbeatMs: 0,
  account: 7,
  runId,
  cashDecimals: 6,
  xyzQuantum: '0.001',
});

interface Sent {
  type: string;
  id: number;
  scope: string;
  instruments?: number[];
}
const sent = (s: FakeSocket) => s.sent as Sent[];
const instrumentSubs = (s: FakeSocket) =>
  sent(s).filter((m) => m.type === 'subscribe' && m.scope === 'instruments');
const unsubs = (s: FakeSocket) => sent(s).filter((m) => m.type === 'unsubscribe');
const listEnd = (s: FakeSocket) => {
  const sub = sent(s)
    .filter((m) => m.type === 'subscribe' && m.scope === 'definitions')
    .at(-1);
  s.emit({ type: 'definitionsEnd', id: sub?.id ?? 0, defSeq: '0' });
};
const future = (id: number, symbol: string, defSeq: number) =>
  definition(id, symbol, 'Future', defSeq, { expiry: '1806048000000000000' });
const releaseEnd = (n: number) => ({ type: 'releaseEnd', ...released(n) });

function market() {
  const net = new FakeNet();
  const timers = new FakeTimers();
  const options = { url: 'u', token: 't', socket: net.factory, timers };
  const client = new MarketClient(options);
  const orders = new OrdersClient(options);
  client.start();
  const first = net.last();
  /** The gateway restarts into another run: the market socket closes and reconnects. */
  const reconnect = (runId: string): FakeSocket => {
    const before = net.sockets.length;
    first.drop();
    timers.advance(60_000);
    const next = net.sockets[before];
    if (next === undefined) throw new Error('no reconnect');
    next.open();
    next.emit(welcome(runId));
    return next;
  };
  return { client, orders, first, reconnect };
}

describe('a run change on the market socket (QA 11)', () => {
  it('sends none of the old ids, then subscribes what the user watched by symbol', () => {
    const { client, first, reconnect } = market();
    client.watch('definitions');
    first.open();
    first.emit(welcome('run-a'));
    first.emit(future(45, 'XYZ-20270105', 1));
    first.emit(future(46, 'XYZ-20270326', 2));
    first.emit(definition(42, 'XYZ-PERP', 'Perpetual', 3));
    listEnd(first);
    client.watchInstrument(45); // the selection
    client.watchInstrument(46, 'chain');
    client.watchInstrument(42, 'chain');
    client.unwatchInstrument(42); // kept (lingering)
    const s = reconnect('run-b');
    // Right after the welcome: the scopes only, no old id.
    expect(instrumentSubs(s)).toEqual([]);
    // The new run starts with an empty list (its listing comes later).
    listEnd(s);
    // The views let the old ids go: nothing is sent for them.
    client.unwatchInstrument(45);
    client.unwatchInstrument(46);
    expect(instrumentSubs(s)).toEqual([]);
    expect(unsubs(s)).toEqual([]);
    // The listing: 45 is now another contract; the watched ones have new ids.
    s.emit(future(45, 'XYZ-20270625', 1));
    s.emit(future(47, 'XYZ-20270105', 2));
    s.emit(future(48, 'XYZ-20270326', 3));
    s.emit(definition(49, 'XYZ-PERP', 'Perpetual', 4));
    expect(instrumentSubs(s)).toEqual([]);
    s.emit(releaseEnd(1));
    // One request, by symbol, never the old run's 45.
    expect(instrumentSubs(s).map((m) => m.instruments)).toEqual([[47, 48, 49]]);
    expect(client.store.instrumentState(47)).toBe('syncing');
    // The views find the same symbols and watch them: already subscribed.
    client.watchInstrument(47);
    client.watchInstrument(48, 'chain');
    expect(instrumentSubs(s).length).toBe(1);
    expect(unsubs(s)).toEqual([]);
  });

  it('an instrument refused UnknownInstrument is retried once its definition arrives, once', () => {
    const { client, first } = market();
    client.watch('definitions');
    first.open();
    first.emit(welcome('run-a'));
    // A link's id, subscribed before the run lists it.
    client.watchInstrument(45);
    const [sub] = instrumentSubs(first);
    first.emit({ type: 'error', reason: 'UnknownInstrument', id: sub?.id, instrument: 45 });
    expect(client.store.instrumentState(45)).toBe('error');
    listEnd(first);
    first.emit(future(45, 'XYZ-20270105', 1));
    first.emit(releaseEnd(1));
    const retry = instrumentSubs(first).at(-1);
    expect(retry?.instruments).toEqual([45]);
    expect(client.store.instrumentState(45)).toBe('syncing');
    // A second refusal is final: no loop.
    first.emit({ type: 'error', reason: 'UnknownInstrument', id: retry?.id, instrument: 45 });
    expect(client.store.instrumentState(45)).toBe('error');
    first.emit(future(45, 'XYZ-20270105', 2));
    first.emit(releaseEnd(2));
    expect(instrumentSubs(first).length).toBe(2);
  });

  it('never unsubscribes an id the server refused', () => {
    const { client, first } = market();
    first.open();
    first.emit(welcome('run-a'));
    client.watchInstrument(45);
    const [sub] = instrumentSubs(first);
    first.emit({ type: 'error', reason: 'Unsupported', id: sub?.id, instrument: 45 });
    client.unwatchInstrument(45);
    for (let k = 0; k < KEPT_UNWATCHED; k++) {
      client.watchInstrument(100 + k);
      client.unwatchInstrument(100 + k);
    }
    // 45 was evicted, but the server never had it.
    expect(unsubs(first).flatMap((m) => m.instruments)).not.toContain(45);
  });
});

describe('the route names the symbol (QA 12)', () => {
  const chooser = () => screen.getByRole('button', { name: /choose instrument/ }).textContent;

  function app(hash: string) {
    const m = market();
    m.first.open();
    m.first.emit(welcome('run-a'));
    m.first.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
    m.first.emit(future(45, 'XYZ-20270105', 2));
    m.first.emit(future(46, 'XYZ-20270326', 3));
    history.replaceState(null, '', hash);
    render(<App market={m.client} orders={m.orders} />);
    act(() => {
      listEnd(m.first);
    });
    return m;
  }

  /** The next run lists the same contracts under other ids: its 45 is another one. */
  function nextRun(reconnect: (runId: string) => FakeSocket) {
    act(() => {
      const s = reconnect('run-b');
      listEnd(s);
      s.emit(future(45, 'XYZ-20270326', 1));
      s.emit(future(47, 'XYZ-20270105', 2));
      s.emit(definition(48, 'XYZ-PERP', 'Perpetual', 3));
      s.emit(releaseEnd(1));
    });
  }

  it('a symbol link keeps its contract across a run change, never the new owner of the id', () => {
    const { reconnect } = app('#s=XYZ-20270105');
    expect(chooser()).toMatch(/^XYZ-20270105/);
    nextRun(reconnect);
    expect(chooser()).toMatch(/^XYZ-20270105/);
    expect(location.hash).toBe('#s=XYZ-20270105');
  });

  it("an old #i= link is read once, as this run's id, and from then on is its symbol", () => {
    const { reconnect } = app('#i=45&v=portfolio');
    expect(location.hash).toBe('#s=XYZ-20270105&v=portfolio');
    nextRun(reconnect);
    // The run's 45 is now XYZ-20270326: the selection stays on XYZ-20270105.
    expect(location.hash).toBe('#s=XYZ-20270105&v=portfolio');
  });

  it('a pick writes the symbol to the hash', () => {
    app('#s=XYZ-20270105');
    act(() => {
      history.replaceState(null, '', '#i=46');
      window.dispatchEvent(new HashChangeEvent('hashchange'));
    });
    expect(chooser()).toMatch(/^XYZ-20270326/);
    expect(location.hash).toBe('#s=XYZ-20270326');
  });

  it('an #i= link not resolved before a run change is dropped, not read in the new run', () => {
    const m = market();
    m.first.open();
    m.first.emit(welcome('run-a'));
    history.replaceState(null, '', '#i=45');
    render(<App market={m.client} orders={m.orders} />);
    nextRun(m.reconnect);
    // Not the new run's 45 (XYZ-20270326): the default, and the link is gone.
    expect(chooser()).toMatch(/^XYZ-PERP/);
    expect(location.hash).toBe('');
  });
});
