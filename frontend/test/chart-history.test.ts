// The chart's history per timeframe: a timeframe above one second reads
// its own bars from `GET /api/v1/candles?tf=` (not only the one second
// bars kept, two hours), pages back while `older` is true (on its own up
// to FRAME_AUTO bars, then as the chart scrolls back, up to FRAME_KEPT),
// merges the live trades at its cut as the one second series does, and
// keeps its generation apart from the other timeframes'.
import { describe, expect, it } from 'vitest';
import { candleSource, MarketClient, tfParam, type CandleGet } from '../src/client/market';
import {
  aggregate,
  CandleSeries,
  FRAME_AUTO,
  FRAME_KEPT,
  TIMEFRAMES,
  timeframeLabel,
  type Candle,
} from '../src/store/candles';
import type { Lots, Ticks } from '../src/units';
import { FakeNet, FakeTimers, released } from './fake';

const S = 1_000_000_000n;
/** The first trade's time: a whole day, so every timeframe's buckets line up. */
const T0 = 1_806_019_200n * S;

/** A trade: `instSeq`, time in ns, price, qty. */
type T = readonly [bigint, bigint, bigint, bigint];

/** `n` trades from `instSeq` 1, `gap` seconds apart, prices moving. */
function trades(n: number, gap: bigint): T[] {
  return Array.from({ length: n }, (_, k): T => {
    const i = BigInt(k);
    return [i + 1n, T0 + i * gap * S, 1_000n + ((i * 7n) % 23n), 1n + (i % 3n)];
  });
}

/** The bars of `seconds` of every trade, as a client that saw them all live. */
function bars(all: readonly T[], seconds: number): readonly Candle[] {
  const s = new CandleSeries(seconds, 1_000_000);
  for (const [, t, p, q] of all) s.add(t, p as Ticks, q as Lots);
  return s.bars();
}

const wireBar = (b: Candle) => ({
  t: b.t.toString(),
  open: b.open.toString(),
  high: b.high.toString(),
  low: b.low.toString(),
  close: b.close.toString(),
  volume: b.volume.toString(),
  pq: b.pq.toString(),
  trades: b.trades,
});

const SECONDS: Record<string, number> = {
  '1s': 1,
  '5s': 5,
  '15s': 15,
  '1m': 60,
  '5m': 300,
  '15m': 900,
  '1h': 3_600,
  '4h': 14_400,
  '1d': 86_400,
};

/**
 * The server: the trades up to `cut` (its view at `viewSeq`), answered
 * at any timeframe in pages of `limit` bars, the newest before `to`.
 */
function server(all: readonly T[], limit = 400) {
  const state = { cut: 0n, viewSeq: 0n, asked: [] as string[] };
  const get: CandleGet = (url) => {
    state.asked.push(url);
    const q = new URLSearchParams(url.split('?')[1]);
    const tf = q.get('tf') ?? '1s';
    const to = q.get('to');
    const held = all.filter(([seq]) => seq <= state.cut);
    const every = bars(held, SECONDS[tf] ?? 1).filter((b) => to === null || b.t < BigInt(to));
    const page = every.slice(-limit);
    const last = held.at(-1);
    return Promise.resolve({
      ok: true,
      status: 200,
      json: () =>
        Promise.resolve({
          instrument: 42,
          tf,
          bars: page.map(wireBar),
          older: every.length > page.length,
          instSeq: (last?.[0] ?? 0n).toString(),
          tradeId: (last?.[0] ?? 0n).toString(),
          sinceT: T0.toString(),
          totalVolume: held.reduce((a, [, , , n]) => a + n, 0n).toString(),
          totalPq: held.reduce((a, [, , p, n]) => a + p * n, 0n).toString(),
          viewSeq: state.viewSeq.toString(),
          complete: true,
          dropped: '0',
          runId: 'r',
          runStart: T0.toString(),
          gaps: [],
        }),
    });
  };
  return { state, get };
}

/** A market client in run `r` watching instrument 42, its history read from `get`. */
function open(get: CandleGet, watch = true) {
  const net = new FakeNet();
  const client = new MarketClient({
    url: 'u',
    token: 't',
    socket: net.factory,
    timers: new FakeTimers(),
  });
  client.start();
  const ws = net.last();
  ws.open();
  ws.emit({
    type: 'welcome',
    protocol: 1,
    feed: 1,
    heartbeatMs: 1000,
    account: 7,
    runId: 'r',
    cashDecimals: 6,
    xyzQuantum: '0.001',
  });
  if (watch) client.watchInstrument(42);
  client.store.setHistorySource(
    candleSource('tok', get, () => 'r'),
    () => Promise.resolve(),
  );
  let feed = 1;
  const snapshot = (instSeq: bigint) => {
    ws.emit({
      type: 'bookSnapshot',
      ...released(feed++),
      instrument: 42,
      instSeq: instSeq.toString(),
      part: 0,
      lastPart: true,
      levels: [],
    });
  };
  const trade = ([seq, t, p, q]: T) => {
    ws.emit({
      type: 'trade',
      ...released(feed++),
      instrument: 42,
      instSeq: seq.toString(),
      eventT: t.toString(),
      tradeId: seq.toString(),
      price: p.toString(),
      qty: q.toString(),
      takerSide: 'bid',
    });
  };
  return {
    store: client.store,
    snapshot,
    trade,
    watch: () => {
      client.watchInstrument(42);
    },
  };
}

describe('the timeframes offered', () => {
  it('include 1h, 4h and 1d, each with the name the server reads', () => {
    expect(TIMEFRAMES.map(timeframeLabel)).toEqual([
      '1s',
      '5s',
      '15s',
      '1m',
      '5m',
      '15m',
      '1h',
      '4h',
      '1d',
    ]);
    for (const s of TIMEFRAMES) expect(tfParam(s)).toBe(timeframeLabel(s));
    expect(tfParam(7)).toBeNull();
  });
});

describe('a timeframe series', () => {
  it('folds live trades into bars of its width, the shared bar merged at the cut', () => {
    const all = trades(40, 100n);
    const s = new CandleSeries(900, FRAME_KEPT, FRAME_AUTO);
    s.wantHistory(true);
    s.restart(20n);
    for (const [q, t, p, n] of all.slice(20, 30)) s.add(t, p as Ticks, n as Lots, q);
    const page = {
      bars: bars(all.slice(0, 25), 900),
      older: false,
      cut: 25n,
      viewSeq: 26n,
      runId: 'r',
      sinceT: T0,
      volume: 0n as Lots,
      pq: 0n,
    };
    expect(s.mergeHistory(s.generation(), page)).toBe('merged');
    // A late live trade at or before the cut is in the history already.
    const late = all[22] as T;
    s.add(late[1], late[2] as Ticks, late[3] as Lots, late[0]);
    for (const [q, t, p, n] of all.slice(30)) s.add(t, p as Ticks, n as Lots, q);
    expect(s.bars()).toEqual(bars(all, 900));
    expect(s.bars()).toEqual(aggregate(bars(all, 1), 900));
  });

  it('keeps FRAME_KEPT bars; reads older ones on its own only below FRAME_AUTO', () => {
    const s = new CandleSeries(60, 3, 2);
    s.restart(0n);
    const page = (n: number, older: boolean) => ({
      bars: bars(trades(n, 60n), 60),
      older,
      cut: BigInt(n),
      viewSeq: BigInt(n) + 1n,
      runId: 'r',
      sinceT: T0,
      volume: 0n as Lots,
      pq: 0n,
    });
    s.mergeHistory(s.generation(), page(1, true));
    expect([s.wantsOlder(), s.hasOlder()]).toEqual([true, true]);
    s.mergeHistory(s.generation(), page(2, true));
    s.restart(0n);
    s.mergeHistory(s.generation(), page(2, true));
    expect([s.wantsOlder(), s.hasOlder()]).toEqual([false, true]);
    // Live bars past the bound drop the oldest.
    s.add(T0 + 600n * S, 1_000n as Ticks, 1n as Lots, 99n);
    s.add(T0 + 660n * S, 1_000n as Ticks, 1n as Lots, 100n);
    expect(s.bars()).toHaveLength(3);
    expect(s.hasOlder()).toBe(false);
  });
});

describe('the store reads a timeframe from the server', () => {
  // 3,000 trades five minutes apart: 1,000 bars of 15m, over ten days.
  const ALL = trades(3_000, 300n);

  it('pages back, merges the live trades at the cut, and reads more as the chart scrolls', async () => {
    const srv = server(ALL);
    const { store, snapshot, trade } = open(srv.get);
    snapshot(2_990n);
    store.wantCandleHistory(42, true, 900);
    for (const t of ALL.slice(2_990, 2_996)) trade(t);
    // The view is ahead of the client's stream: its cut is 2,995.
    srv.state.cut = 2_995n;
    srv.state.viewSeq = 2_995n;
    await store.loadCandleHistory(42, 900);
    const frame = store.candleSeries(42, 900);
    expect(frame?.cut()).toBe(2_995n);
    // On its own: pages of 400 until FRAME_AUTO bars (two pages).
    const fifteen = srv.state.asked.filter((u) => u.includes('tf=15m'));
    expect(fifteen[0]).toBe('/api/v1/candles/42?tf=15m');
    expect(fifteen).toHaveLength(2);
    expect(fifteen[1]).toMatch(/tf=15m&to=\d+$/);
    expect(frame?.bars()).toHaveLength(800);
    // The one second series is read at 1s, as before.
    expect(srv.state.asked[0]).toBe('/api/v1/candles/42?tf=1s');
    // Live trades after the cut fold into the newest bar.
    for (const t of ALL.slice(2_996)) trade(t);
    // 800 bars of history (199 older ones left) and the newest from live trades.
    expect(frame?.bars()).toEqual(bars(ALL, 900).slice(-801));
    // The chart scrolled back: one more page, then nothing older.
    expect(frame?.hasOlder()).toBe(true);
    await Promise.all([store.loadOlderCandles(42, 900), store.loadOlderCandles(42, 900)]);
    expect(srv.state.asked.filter((u) => u.includes('tf=15m'))).toHaveLength(3);
    expect(frame?.bars()).toEqual(bars(ALL, 900));
    expect(frame?.hasOlder()).toBe(false);
    await store.loadOlderCandles(42, 900);
    expect(srv.state.asked.filter((u) => u.includes('tf=15m'))).toHaveLength(3);
    // Far more than two hours: ten days of 15m bars, every one whole.
    const span = (frame?.bars().at(-1)?.t ?? 0n) - (frame?.bars()[0]?.t ?? 0n);
    expect(span / S).toBeGreaterThan(9n * 86_400n);
  });

  it('a chart that switches to an instrument before its first message still reads its timeframe', async () => {
    const srv = server(ALL);
    const { store, snapshot, trade, watch } = open(srv.get, false);
    // The chart's effect runs before the app's watch (a child's effects
    // run first): no state for the instrument yet.
    store.wantCandleHistory(42, true, 900);
    expect(store.candleSeries(42, 900)).toBeUndefined();
    watch();
    snapshot(2_990n);
    for (const t of ALL.slice(2_990, 2_996)) trade(t);
    srv.state.cut = 2_995n;
    srv.state.viewSeq = 2_995n;
    await store.loadCandleHistory(42, 900);
    expect(srv.state.asked.filter((u) => u.includes('tf=15m'))).toHaveLength(2);
    expect(store.candleSeries(42, 900)?.bars()).toHaveLength(800);
  });

  it('a want withdrawn before the first message is not applied', () => {
    const srv = server(ALL);
    const { store, snapshot, watch } = open(srv.get, false);
    store.wantCandleHistory(42, true, 900);
    store.wantCandleHistory(42, false, 900);
    watch();
    snapshot(2_990n);
    expect(store.candleSeries(42, 900)).toBeUndefined();
  });

  it('a series made after the snapshot starts from the current instSeq: a view behind it is asked again', async () => {
    const srv = server(ALL);
    const { store, snapshot, trade } = open(srv.get);
    snapshot(2_980n);
    for (const t of ALL.slice(2_980, 2_990)) trade(t);
    // The base series is merged first, then the chart switches to 1h.
    srv.state.cut = 2_990n;
    srv.state.viewSeq = 2_990n;
    await store.loadCandleHistory(42);
    srv.state.cut = 2_985n;
    srv.state.viewSeq = 2_985n;
    store.wantCandleHistory(42, true, 3_600);
    for (const t of ALL.slice(2_990, 2_995)) trade(t);
    let tries = 0;
    store.setHistorySource(
      candleSource(
        'tok',
        (url, init) => {
          // Behind the series' start (2,990) twice, then caught up.
          if (++tries === 3) {
            srv.state.cut = 2_992n;
            srv.state.viewSeq = 2_993n;
          }
          return srv.get(url, init);
        },
        () => 'r',
      ),
      () => Promise.resolve(),
    );
    await store.loadCandleHistory(42, 3_600);
    const hour = store.candleSeries(42, 3_600);
    expect(hour?.cut()).toBe(2_992n);
    for (const t of ALL.slice(2_995)) trade(t);
    expect(hour?.bars()).toEqual(bars(ALL, 3_600));
    expect(store.candleSeries(42)?.bars()).toEqual(bars(ALL, 1).slice(-3_000));
  });

  it('a new snapshot drops an answer in flight; timeframes keep their own generations', async () => {
    const srv = server(ALL);
    let hold: (() => void) | null = null;
    const slow: CandleGet = (url, init) =>
      url.includes('tf=15m') && hold === null
        ? new Promise((resolve) => {
            hold = () => {
              resolve(srv.get(url, init));
            };
          })
        : srv.get(url, init);
    const { store, snapshot, trade } = open(slow);
    snapshot(2_990n);
    srv.state.cut = 2_990n;
    srv.state.viewSeq = 2_990n;
    store.wantCandleHistory(42, true, 900);
    store.wantCandleHistory(42, true, 86_400);
    const first = store.loadCandleHistory(42, 900);
    await store.loadCandleHistory(42, 86_400);
    const day = store.candleSeries(42, 86_400);
    const fifteen = store.candleSeries(42, 900);
    expect(day?.bars()).toEqual(bars(ALL.slice(0, 2_990), 86_400));
    const gen = fifteen?.generation();
    // A resubscription: every series starts a new generation.
    snapshot(2_990n);
    expect(fifteen?.generation()).toBe((gen ?? 0) + 1);
    expect(day?.cut()).toBeNull();
    // The day bars stay shown until the next answer.
    expect(day?.bars()).toHaveLength(11);
    (hold as unknown as () => void)();
    await first;
    expect(fifteen?.cut()).toBeNull();
    expect(fifteen?.hasHistory()).toBe(false);
    for (const t of ALL.slice(2_990)) trade(t);
    srv.state.cut = 3_000n;
    srv.state.viewSeq = 3_000n;
    await store.loadCandleHistory(42, 900);
    await store.loadCandleHistory(42, 86_400);
    expect(fifteen?.bars()).toEqual(bars(ALL, 900).slice(-800));
    expect(day?.bars()).toEqual(bars(ALL, 86_400));
    // Leaving a timeframe before its history merged drops its pending load.
    store.wantCandleHistory(42, true, 300);
    const five = store.candleSeries(42, 300);
    const g5 = five?.generation();
    store.wantCandleHistory(42, false, 300);
    expect(five?.generation()).toBe((g5 ?? 0) + 1);
  });

  it('asks the server by its timeframe names; another timeframe in the answer is refused', async () => {
    const srv = server(ALL);
    srv.state.cut = 10n;
    srv.state.viewSeq = 10n;
    const source = candleSource('tok', srv.get, () => 'r');
    for (const s of TIMEFRAMES) await source(42, null, s);
    expect(srv.state.asked.map((u) => u.split('tf=')[1])).toEqual(TIMEFRAMES.map(timeframeLabel));
    expect((await source(42, null, 7)).kind).toBe('missing');
    const wrong: CandleGet = (url, init) => srv.get(url.replace('tf=1h', 'tf=1m'), init);
    expect((await candleSource('tok', wrong, () => 'r')(42, null, 3_600)).kind).toBe('retry');
  });
});
