// XM8-24: the candle history. A history page merges with the live trades
// at its cut (no trade twice, none lost, the shared second whole), older
// pages go in front, a restart drops stale answers, a view behind the
// snapshot is asked again, failed reads are retried, the live trades are
// kept only for a charted series, and the indicators over history plus
// live trades are those over the same trades seen live, the VWAP the run's.
import { describe, expect, it } from 'vitest';
import { candleSource, type CandleGet } from '../src/client/market';
import { aggregate, CandleSeries, EARLY_KEPT, type HistoryPage } from '../src/store/candles';
import { MarketStore, type HistoryRead } from '../src/store/market';
import { barGeometry, scaleOf, sumsGeometry } from '../src/ui/chart/geometry';
import { ema, macd, rsi, vwap } from '../src/ui/chart/indicators';
import { publishedFromWire, type Lots, type Ticks } from '../src/units';
import { decodeCandlePage } from '../src/wire/candles';
import type { InstrumentId } from '../src/wire/messages';

const S = 1_000_000_000n;

/** A trade: `instSeq`, time in ns, price, qty. */
type T = readonly [bigint, bigint, bigint, bigint];

/** The trades straight into a series, as a client that saw them all live. */
function live(trades: readonly T[]): CandleSeries {
  const s = new CandleSeries();
  for (const [, t, p, q] of trades) s.add(t, p as Ticks, q as Lots);
  return s;
}

/** The server's page of `trades`: their one-second bars and the cut after the last. */
function page(trades: readonly T[], older = false, all: readonly T[] = trades): HistoryPage {
  const bars = live(trades).bars();
  const last = trades.at(-1);
  return {
    bars,
    older,
    cut: last?.[0] ?? 0n,
    viewSeq: (last?.[0] ?? 0n) + 1n,
    runId: 'r',
    sinceT: all[0]?.[1] ?? 0n,
    volume: all.reduce((a, [, , , q]) => a + q, 0n) as Lots,
    pq: all.reduce((a, [, , p, q]) => a + p * q, 0n),
  };
}

// Prices move so the indicators are not flat; the third second is shared.
const TRADES: readonly T[] = Array.from({ length: 40 }, (_, n): T => {
  const i = BigInt(n);
  return [i + 1n, (i / 3n) * S + i * 1000n, 100n + ((i * 7n) % 11n), 1n + (i % 4n)];
});

const addLive = (s: CandleSeries, trades: readonly T[]) => {
  for (const [q, t, p, n] of trades) s.add(t, p as Ticks, n as Lots, q);
};

/** A series charted from a snapshot at `instSeq`. */
function charted(snapshotSeq: bigint): CandleSeries {
  const s = new CandleSeries();
  s.wantHistory(true);
  s.restart(snapshotSeq);
  return s;
}

describe('the merge at the cut', () => {
  it('history then the live trades after the cut equal every trade live, the shared second whole', () => {
    // The client saw trades from instSeq 5 on; the history's cut is 8,
    // inside the second that holds 7, 8 and 9.
    const s = charted(4n);
    addLive(s, TRADES.slice(4, 12));
    expect(s.mergeHistory(s.generation(), page(TRADES.slice(0, 8)))).toBe('merged');
    // A live trade at or before the cut arriving late is in the history already.
    addLive(s, [TRADES[6] as T]);
    addLive(s, TRADES.slice(12));
    const all = live(TRADES);
    expect(s.bars()).toEqual(all.bars());
    expect(s.totals()?.volume).toBe(all.totals()?.volume);
    expect(s.totals()?.pq).toBe(all.totals()?.pq);
    expect(s.historyState()).toBe('loaded');
  });

  it('a page from a view behind the snapshot is refused: its trades would be lost', () => {
    const s = charted(20n);
    addLive(s, TRADES.slice(20, 25));
    const behind = { ...page(TRADES.slice(0, 15)), viewSeq: 19n };
    expect(s.mergeHistory(s.generation(), behind)).toBe('behind');
    expect(s.cut()).toBeNull();
    // Caught up: the view's answer holds every trade to the snapshot.
    expect(s.mergeHistory(s.generation(), page(TRADES.slice(0, 20)))).toBe('merged');
    addLive(s, TRADES.slice(25));
    expect(s.bars()).toEqual(live(TRADES).bars());
  });

  it('a page for an older generation is dropped; a restart loads again', () => {
    const s = charted(1n);
    const gen = s.generation();
    s.restart(2n);
    expect(s.mergeHistory(gen, page(TRADES.slice(0, 5)))).toBe('stale');
    expect(s.mergeHistory(s.generation(), page(TRADES.slice(0, 5)))).toBe('merged');
    expect(s.cut()).toBe(5n);
    s.restart(9n);
    expect(s.cut()).toBeNull();
    expect(s.bars().length).toBeGreaterThan(0);
  });

  it('older pages go in front, without the bars already held', () => {
    const s = charted(0n);
    const newest = { ...page(TRADES.slice(18), true), cut: 40n, viewSeq: 41n };
    expect(s.mergeHistory(s.generation(), newest)).toBe('merged');
    expect(s.wantsOlder()).toBe(true);
    // The older page overlaps by one second (the server answers by bar start).
    expect(s.prependHistory(s.generation(), page(TRADES.slice(0, 21), false))).toBe(true);
    expect(s.wantsOlder()).toBe(false);
    expect(s.bars().map((b) => b.t)).toEqual(
      live(TRADES)
        .bars()
        .map((b) => b.t),
    );
  });
});

describe('the live trades kept for the merge', () => {
  it('are kept only while a chart wants the history, and dropped when it stops', () => {
    const s = new CandleSeries();
    s.restart(0n);
    addLive(s, TRADES.slice(0, 5));
    // Not charted: nothing kept; the page holds what it holds.
    s.mergeHistory(s.generation(), page(TRADES.slice(0, 2)));
    expect(s.bars()).toEqual(live(TRADES.slice(0, 2)).bars());

    const c = charted(0n);
    addLive(c, TRADES.slice(0, 5));
    const gen = c.generation();
    c.wantHistory(false);
    // The buffer and the load in flight go together.
    expect(c.generation()).toBe(gen + 1);
    expect(c.mergeHistory(gen, page(TRADES.slice(0, 2)))).toBe('stale');
  });

  it('stop at the cap', () => {
    const s = charted(0n);
    for (let i = 0; i < EARLY_KEPT + 50; i++) {
      s.add(S * BigInt(i), 100n as Ticks, 1n as Lots, BigInt(i + 1));
    }
    s.mergeHistory(s.generation(), page([]));
    expect(s.totals()?.volume).toBe(BigInt(EARLY_KEPT));
  });
});

const scale = scaleOf(publishedFromWire('1'), publishedFromWire('1'));

describe('indicator continuity', () => {
  it('the indicators over history and live trades equal those over the same trades live', () => {
    const s = charted(25n);
    s.mergeHistory(s.generation(), page(TRADES.slice(0, 25)));
    addLive(s, TRADES.slice(25));
    for (const tf of [1, 5, 60]) {
      const a = aggregate(s.bars(), tf);
      const b = aggregate(live(TRADES).bars(), tf);
      const g = (c: typeof a) => c.map((x) => barGeometry(x, scale));
      const close = (c: typeof a) => g(c).map((x) => x.close);
      expect(ema(close(a), 5)).toEqual(ema(close(b), 5));
      expect(rsi(close(a), 3)).toEqual(rsi(close(b), 3));
      expect(macd(close(a), 3, 6, 2)).toEqual(macd(close(b), 3, 6, 2));
      const pv = (c: typeof a) => [g(c).map((x) => x.pq), g(c).map((x) => x.volume)] as const;
      expect(vwap(...pv(a))).toEqual(vwap(...pv(b)));
    }
  });

  it("the VWAP is the run's with only the newest page held", () => {
    // Only the last 20 trades' bars are held; the totals are the run's.
    const s = charted(40n);
    s.mergeHistory(s.generation(), page(TRADES.slice(20), true, TRADES));
    const t = s.totals();
    if (t === null) throw new Error('no totals');
    const held = s.bars();
    const seed = sumsGeometry(
      t.pq - held.reduce((a, b) => a + b.pq, 0n),
      t.volume - held.reduce((a, b) => a + b.volume, 0n),
      scale,
    );
    const g = held.map((b) => barGeometry(b, scale));
    const line = vwap(
      g.map((b) => b.pq),
      g.map((b) => b.volume),
      seed,
    );
    const whole = live(TRADES)
      .bars()
      .map((b) => barGeometry(b, scale));
    const run = vwap(
      whole.map((b) => b.pq),
      whole.map((b) => b.volume),
    );
    expect(line.at(-1)).toBeCloseTo(run.at(-1) ?? 0, 9);
  });
});

describe('the candles answer and its reads', () => {
  const wire = {
    instrument: 42,
    tf: '1s',
    bars: [
      {
        t: '1000000000',
        open: '10',
        high: '12',
        low: '9',
        close: '11',
        volume: '3',
        pq: '33',
        trades: 2,
      },
    ],
    older: true,
    instSeq: '17',
    tradeId: '5',
    sinceT: '1000000000',
    totalVolume: '3',
    totalPq: '33',
    feedSeq: '9',
    releaseT: '1',
    viewSeq: '19',
    complete: true,
    dropped: '0',
    runId: 'r',
  };

  it('decodes a page and refuses a malformed one', () => {
    expect(decodeCandlePage(wire, 42)).toEqual({
      bars: [{ t: S, open: 10n, high: 12n, low: 9n, close: 11n, volume: 3n, pq: 33n, trades: 2 }],
      older: true,
      cut: 17n,
      viewSeq: 19n,
      runId: 'r',
      sinceT: S,
      volume: 3n,
      pq: 33n,
    });
    expect(decodeCandlePage(wire, 43)).toBeNull();
    expect(decodeCandlePage({ ...wire, instSeq: 17 }, 42)).toBeNull();
    expect(decodeCandlePage({ ...wire, viewSeq: undefined }, 42)).toBeNull();
    expect(decodeCandlePage({ ...wire, bars: [{ t: '-1' }] }, 42)).toBeNull();
    const bar = wire.bars[0];
    for (const trades of [1.5, -1, 0]) {
      expect(decodeCandlePage({ ...wire, bars: [{ ...bar, trades }] }, 42)).toBeNull();
    }
  });

  it('reads with the bearer token, pages with `to`, and sorts the failures', async () => {
    const asked: [string, string | undefined][] = [];
    let answer: { ok: boolean; status: number; body: unknown } = {
      ok: true,
      status: 200,
      body: wire,
    };
    const get: CandleGet = (url, init) => {
      asked.push([url, init.headers['Authorization']]);
      return Promise.resolve({
        ok: answer.ok,
        status: answer.status,
        json: () => Promise.resolve(answer.body),
      });
    };
    let run: string | null = 'r';
    const source = candleSource('tok', get, () => run);
    const first = await source(42, null);
    expect(first.kind === 'page' && first.page.cut).toBe(17n);
    await source(42, 5n);
    expect(asked).toEqual([
      ['/api/v1/candles/42?tf=1s', 'Bearer tok'],
      ['/api/v1/candles/42?tf=1s&to=5', 'Bearer tok'],
    ]);
    run = 'other';
    expect((await source(42, null)).kind).toBe('retry');
    run = 'r';
    answer = { ok: false, status: 404, body: null };
    expect((await source(42, null)).kind).toBe('missing');
    answer = { ok: false, status: 503, body: null };
    expect((await source(42, null)).kind).toBe('retry');
    answer = { ok: true, status: 200, body: { nope: 1 } };
    expect((await source(42, null)).kind).toBe('retry');
  });
});

describe('the store loads the history', () => {
  /** A store with instrument 42 charted from a snapshot at `snapshotSeq`, and its reads scripted. */
  function setup(reads: (to: bigint | null, n: number) => Promise<HistoryRead>, snapshotSeq = 18n) {
    const store = new MarketStore(() => undefined);
    const id: InstrumentId = 42;
    const series = (store['entry'](id) as unknown as { candles: CandleSeries }).candles;
    series.wantHistory(true);
    series.restart(snapshotSeq);
    const waits: number[] = [];
    let n = 0;
    store.setHistorySource(
      (_, to) => reads(to, n++),
      (ms) => {
        waits.push(ms);
        return Promise.resolve();
      },
    );
    return { store, id, series, waits };
  }

  it('the newest page, then older ones in front', async () => {
    const pages: (bigint | null)[] = [];
    const { store, id, series } = setup((to) => {
      pages.push(to);
      return Promise.resolve({
        kind: 'page',
        page:
          to === null
            ? { ...page(TRADES.slice(18), true), cut: 40n, viewSeq: 41n }
            : page(TRADES.slice(0, 18)),
      });
    });
    await store.loadCandleHistory(id);
    expect(pages[0]).toBeNull();
    expect(pages).toHaveLength(2);
    expect(series.bars()).toEqual(live(TRADES).bars());
  });

  it('retries failed reads with a capped backoff, then merges', async () => {
    const { store, id, series, waits } = setup((_, n) =>
      Promise.resolve(
        n < 8 ? { kind: 'retry' } : { kind: 'page', page: page(TRADES.slice(0, 20)) },
      ),
    );
    await store.loadCandleHistory(id);
    expect(series.cut()).toBe(20n);
    expect(waits).toEqual([500, 1000, 2000, 4000, 8000, 10000, 10000, 10000]);
  });

  it('asks again while the view is behind the snapshot', async () => {
    const { store, id, series, waits } = setup((_, n) =>
      Promise.resolve({
        kind: 'page',
        page: { ...page(TRADES.slice(0, 20)), viewSeq: n < 2 ? 10n : 21n },
      }),
    );
    await store.loadCandleHistory(id);
    expect(series.cut()).toBe(20n);
    expect(waits).toHaveLength(2);
  });

  it('an instrument the view does not know is retried a few times, then unavailable', async () => {
    const { store, id, series, waits } = setup(() => Promise.resolve({ kind: 'missing' }));
    await store.loadCandleHistory(id);
    expect(series.historyState()).toBe('unavailable');
    expect(series.cut()).toBeNull();
    expect(waits).toHaveLength(5);
    // A new listing the view applied in time: merged.
    const late = setup((_, n) =>
      Promise.resolve(
        n < 3 ? { kind: 'missing' } : { kind: 'page', page: page(TRADES.slice(0, 20)) },
      ),
    );
    await late.store.loadCandleHistory(late.id);
    expect(late.series.historyState()).toBe('loaded');
  });

  it('a restart during the load drops its answer; the next load merges', async () => {
    let release: (r: HistoryRead) => void = () => undefined;
    const { store, id, series } = setup(
      (_, n) =>
        n === 0
          ? new Promise<HistoryRead>((r) => {
              release = r;
            })
          : Promise.resolve({ kind: 'page', page: { ...page(TRADES.slice(0, 30)), viewSeq: 99n } }),
      18n,
    );
    const first = store.loadCandleHistory(id);
    series.restart(25n);
    release({ kind: 'page', page: page(TRADES.slice(0, 20)) });
    await first;
    expect(series.cut()).toBeNull();
    await store.loadCandleHistory(id);
    expect(series.cut()).toBe(30n);
  });

  it('one load per series and generation; none before the first snapshot of a live run', async () => {
    let calls = 0;
    const { store, id, series } = setup(() => {
      calls++;
      return Promise.resolve({ kind: 'page', page: page(TRADES.slice(0, 20)) });
    });
    await Promise.all([store.loadCandleHistory(id), store.loadCandleHistory(id)]);
    expect(calls).toBe(1);
    // Merged: going back to the chart does not read it again.
    await store.loadCandleHistory(id);
    expect(calls).toBe(1);
    expect(series.cut()).toBe(20n);

    const fresh = new MarketStore(() => undefined);
    (fresh['entry'](7) as unknown as { candles: CandleSeries }).candles.wantHistory(true);
    let asked = false;
    fresh.setHistorySource(() => {
      asked = true;
      return Promise.resolve({ kind: 'retry' });
    });
    await fresh.loadCandleHistory(7);
    expect(asked).toBe(false);
  });
});
