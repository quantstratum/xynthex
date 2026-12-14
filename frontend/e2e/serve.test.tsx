// The frontend end to end test (XM4-20, X-M4 gate item 7, docs/plan/x-m4.md
// section 6): the frontend's own clients and stores against
// `xynthex-e2e-serve` (the R-M4 gate variant served by `serve_with` on a
// scripted wall the test steps), over the real WS edge on loopback. No
// result depends on wall time: the server's wall moves only when this test
// says so, and every wait here is on a condition, bounded only to end a
// hang.
//
// 1. Market data: at the run's end the navigator lists every instrument
//    the core holds at the last release, every product is present, and
//    each book the client holds equals the core's book on the tape there.
// 2. Orders and the account view: an order session opened, a limit order
//    resting then cancelled, a market order filled; the open orders, the
//    fills, the positions and the collateral follow.
// 3. Rendering (testing-library in jsdom; a real-browser run is a later
//    item): the ladder of one instrument of each product shows its book.
import { spawn, type ChildProcessWithoutNullStreams } from 'node:child_process';
import { mkdirSync, rmSync } from 'node:fs';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { afterAll, describe, expect, it } from 'vitest';
import { builtinEnvironments } from 'vitest/runtime';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import { browserSocket, browserTimers } from '../src/client/transport';
import { MarketStore, type Instrument } from '../src/store/market';
import { decodeServer } from '../src/wire/decode';
import type { SocketFactory } from '../src/client/transport';
import { Ladder, LADDER_DEPTH } from '../src/ui/Ladder';
import { navigatorRows } from '../src/ui/navigatorRows';
import { formatPrice, ticksFromWire } from '../src/units';

/** A failure-only bound on every wait. */
const BOUND_MS = 300_000;
/** Steps of the order script: open, rest, cancel, fill, close. */
const STEPS = 5;

type Line = Record<string, unknown>;

/** The server's JSON lines, read in order. */
class Lines {
  private readonly queue: Line[] = [];
  private waiting: ((l: Line) => void) | null = null;
  constructor(child: ChildProcessWithoutNullStreams) {
    createInterface({ input: child.stdout }).on('line', (text) => {
      const line = JSON.parse(text) as Line;
      if ('error' in line) throw new Error(`xynthex-e2e-serve: ${String(line['error'])}`);
      if (this.waiting) {
        const w = this.waiting;
        this.waiting = null;
        w(line);
      } else this.queue.push(line);
    });
  }
  next(): Promise<Line> {
    const queued = this.queue.shift();
    if (queued) return Promise.resolve(queued);
    return new Promise((resolve, reject) => {
      const t = setTimeout(() => {
        reject(new Error('no line from xynthex-e2e-serve'));
      }, BOUND_MS);
      this.waiting = (l) => {
        clearTimeout(t);
        resolve(l);
      };
    });
  }
  async expect(key: string): Promise<Line> {
    const line = await this.next();
    if (!(key in line)) throw new Error(`expected ${key}, got ${JSON.stringify(line)}`);
    return line;
  }
}

/** The browser socket, with every text frame it receives kept. */
function recording(frames: string[]): SocketFactory {
  return (url) => {
    const socket = browserSocket(url);
    const wrapped = { ...socket };
    Object.defineProperty(wrapped, 'onmessage', {
      get: () => socket.onmessage,
      set: (f: ((text: string) => void) | null) => {
        socket.onmessage =
          f === null
            ? null
            : (text) => {
                frames.push(text);
                f(text);
              };
      },
    });
    for (const k of ['onopen', 'onclose'] as const) {
      Object.defineProperty(wrapped, k, {
        get: () => socket[k],
        set: (f: (() => void) | null) => {
          socket[k] = f;
        },
      });
    }
    return wrapped;
  };
}

/**
 * A market store fed the recorded stream, held open: the client's own
 * store stops showing books once its connection closes at the run's end.
 */
function replayed(frames: readonly string[]): MarketStore {
  const store = new MarketStore(() => undefined);
  store.setConnection('open');
  store.subscribed('all');
  for (const text of frames) {
    const m = decodeServer(text);
    if (m.type === 'welcome' || m.type === 'subscribed' || m.type === 'error') continue;
    store.apply(m);
  }
  return store;
}

/** Waits until `cond` holds, polling; the bound only ends a hang. */
async function until(what: string, cond: () => boolean): Promise<void> {
  const end = Date.now() + BOUND_MS;
  while (!cond()) {
    if (Date.now() > end) throw new Error(`timed out waiting for ${what}`);
    await new Promise((r) => setTimeout(r, 2));
  }
}

const product = (i: Instrument): string =>
  i.kind === 'Option'
    ? `Option ${i.putCall === 'Call' ? 'call' : 'put'}`
    : typeof i.kind === 'string'
      ? i.kind
      : 'Other';

function levels(store: MarketStore, id: number): string[] {
  const book = store.book(id);
  if (!book) return [];
  return [
    ...book.bids.map((l) => `bid ${l.price.toString()} ${l.qty.toString()}`),
    ...book.asks.map((l) => `ask ${l.price.toString()} ${l.qty.toString()}`),
  ].sort();
}

const bin = process.env['XYNTHEX_E2E_BIN'];
const runDir = join(process.cwd(), '.e2e', `run-${String(process.pid)}`);

describe('the frontend against xynthex serve', () => {
  let child: ChildProcessWithoutNullStreams | null = null;
  afterAll(() => {
    child?.kill();
    rmSync(join(process.cwd(), '.e2e'), { recursive: true, force: true });
  });

  it('shows all books, trades, and renders the ladders', async () => {
    mkdirSync(join(process.cwd(), '.e2e'), { recursive: true });
    // `npm run e2e` is run only with the binary (the CI job builds it).
    if (bin === undefined) throw new Error('XYNTHEX_E2E_BIN names no xynthex-e2e-serve binary');
    child = spawn(bin, [runDir, String(STEPS)]);
    child.stderr.on('data', () => undefined);
    const lines = new Lines(child);
    const send = (cmd: string) => child?.stdin.write(`${cmd}\n`);

    const hello = await lines.expect('ws');
    const url = `ws://${String(hello['ws'])}/ws`;
    const common = { url, socket: browserSocket, timers: browserTimers };
    const frames: string[] = [];
    const market = new MarketClient({
      ...common,
      socket: recording(frames),
      token: String(hello['operatorToken']),
    });
    const orders = new OrdersClient({ ...common, token: String(hello['accountToken']) });
    market.watch('all');
    market.start();
    orders.start();
    await lines.expect('parked');
    await until('the definitions and the account', () => {
      return market.store.definitionsState() === 'live' && orders.accountId() !== null;
    });
    send('go');

    // The order script: one push per scripted step.
    await lines.expect('step');
    // The account view's snapshot first: the edge takes one wait at a
    // time, and an open during the snapshot is refused.
    await until('the account view', () => orders.account.version('orders') > 0);
    expect(orders.openSession('accountDefault')).toBe(true);
    await lines.expect('step');
    await until('the order session', () => orders.account.sessionState() === 'open');
    const perp = market.store
      .instrumentList()
      .filter((i) => i.kind === 'Perpetual')
      .sort((a, b) => a.id - b.id)[0];
    if (!perp) throw new Error('no perpetual listed');
    const bid = market.store.top(perp.id)?.bid?.price ?? 1000n;
    const resting = ticksFromWire((bid > 2n ? bid - 1n : 1n).toString());
    expect(
      orders.newOrder({
        instrument: perp.id,
        side: 'buy',
        ordType: 'limit',
        price: resting,
        qty: perp.minQty,
        tif: 'gtc',
      }),
    ).not.toBeNull();
    await lines.expect('step');
    await until('the resting order', () => orders.account.openOrders().length === 1);
    const open = orders.account.openOrders()[0];
    if (!open) throw new Error('no open order');
    expect(orders.cancel(open.orderId)).not.toBeNull();
    await lines.expect('step');
    await until('the cancel', () => orders.account.openOrders().length === 0);
    expect(
      orders.newOrder({
        instrument: perp.id,
        side: 'buy',
        ordType: 'market',
        price: ticksFromWire('0'),
        qty: perp.minQty,
        tif: 'ioc',
      }),
    ).not.toBeNull();
    await lines.expect('step');
    await until('the fill', () => orders.account.fillList().length > 0);
    expect(orders.closeSession()).toBe(true);

    // A late client (XM8-24): a second market client that connects mid
    // run merges the history from `GET /api/v1/candles` with its live
    // trades. At the same `instSeq` its bars equal those of the client that
    // saw every trade live (the edge closes at the seal, so before it).
    const late = new MarketClient({ ...common, token: String(hello['operatorToken']) }, (u, init) =>
      fetch(`http://${String(hello['ws'])}${u}`, init),
    );
    late.watchInstrument(perp.id);
    late.start();
    await until(
      'the late snapshot',
      () => (late.store.candleSeries(perp.id)?.generation() ?? 0) > 0,
    );
    late.store.wantCandleHistory(perp.id, true);
    await late.store.loadCandleHistory(perp.id);
    expect(late.store.candleSeries(perp.id)?.historyState()).toBe('loaded');
    const text = (v: unknown) =>
      JSON.stringify(v, (_, x: unknown) => (typeof x === 'bigint' ? x.toString() : x));
    await until(
      'the late client equal to the live one',
      () =>
        late.store.instSeq(perp.id) === market.store.instSeq(perp.id) &&
        text(late.store.candles(perp.id)) === text(market.store.candles(perp.id)),
    );
    expect(late.store.candles(perp.id).length, 'history bars').toBeGreaterThanOrEqual(2);
    expect(late.store.candleSeries(perp.id)?.totals()?.volume).toBe(
      market.store.candleSeries(perp.id)?.totals()?.volume,
    );
    late.stop();
    await until('the position', () => orders.account.positionList().length > 0);
    expect(orders.account.collateralView()).not.toBeNull();
    expect(orders.account.fillList().every((f) => f.instrument === perp.id)).toBe(true);

    // The run's end: the stream stops at runEnded.
    await lines.expect('sealed');
    await until('the end of the stream', () => market.store.runEnded());
    const releaseT = market.store.simulatedTime();
    if (releaseT === null) throw new Error('no release seen');
    send(`release ${releaseT.toString()}`);
    const expected = (await lines.expect('expected'))['expected'] as {
      books: [number, [string, string, string][]][];
    };

    const store = replayed(frames);
    // 1. The navigator lists every instrument the core holds, every
    //    product present, and every book equals the tape's.
    const listed = navigatorRows(store.instrumentList())
      .filter((r) => r.kind === 'instrument')
      .map((r) => r.instrument);
    const ids = new Set(listed.map((i) => i.id));
    const wanted = new Map(expected.books);
    const core = [...wanted.keys()];
    expect(core.length).toBeGreaterThan(0);
    // The navigator lists exactly the instruments listed by the release
    // on the tape (expired ones included), no more and no fewer.
    expect([...ids].sort((a, b) => a - b)).toEqual([...core].sort((a, b) => a - b));
    const products = new Set(listed.filter((i) => core.includes(i.id)).map(product));
    for (const p of ['Spot', 'Future', 'Perpetual', 'Option call', 'Option put']) {
      expect(products.has(p), p).toBe(true);
    }
    for (const id of core) {
      const want = (wanted.get(id) ?? [])
        .map(([side, price, qty]) => `${side} ${price} ${qty}`)
        .sort();
      expect(levels(store, id), `book ${String(id)}`).toEqual(want);
    }

    // The market trades list: the perpetual traded (the client's own fill
    // among its trades).
    expect(store.trades(perp.id).length, 'perpetual trades').toBeGreaterThan(0);

    // 3. The ladder of one instrument of each product, rendered in jsdom
    //    once the sockets are closed.
    market.stop();
    orders.stop();
    const dom = await builtinEnvironments.jsdom.setup(globalThis, {});
    const { cleanup, render, screen } = await import('@testing-library/react');
    for (const p of ['Spot', 'Future', 'Perpetual', 'Option call', 'Option put']) {
      const i = listed
        .filter((x) => core.includes(x.id) && product(x) === p)
        .sort((a, b) => {
          const ba = store.book(a.id);
          const bb = store.book(b.id);
          return (
            (bb ? bb.bids.length + bb.asks.length : 0) - (ba ? ba.bids.length + ba.asks.length : 0)
          );
        })[0];
      if (!i) throw new Error(`no ${p}`);
      const book = store.book(i.id);
      if (!book) throw new Error(`no book for ${String(i.id)}`);
      const { unmount } = render(<Ladder store={store} id={i.id} />);
      const rows = screen.getByLabelText('depth ladder').querySelectorAll('tbody tr');
      const shown =
        Math.min(book.asks.length, LADDER_DEPTH) + Math.min(book.bids.length, LADDER_DEPTH);
      expect(rows.length, p).toBe(shown);
      // A linear book is never empty at the end of the gate variant: the
      // makers quote it (an option leaf may be).
      if (p === 'Spot' || p === 'Future' || p === 'Perpetual') {
        expect(shown, `${p} has levels`).toBeGreaterThan(0);
      }
      const best = book.bids[0] ?? book.asks[0];
      if (best)
        expect(screen.getAllByText(formatPrice(best.price, i.tick)).length).toBeGreaterThan(0);
      unmount();
    }
    cleanup();
    await dom.teardown(globalThis);
  });
});
