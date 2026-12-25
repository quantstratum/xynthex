// OHLCV candles built in the client from the `trade` stream (XM8-02), on
// simulated event time. Prices stay ticks and quantities lots (`bigint`):
// the chart turns them into geometry, never into shown text.
//
// The store keeps one-second bars per instrument, bounded (the live edge,
// the run's totals and the 1s chart). A coarser timeframe the chart shows
// has a series of its own, of bars that wide (`CandleSeries` with
// `seconds`), read from the server at that timeframe so its history is
// not bounded by the one-second bars kept. The history before the client
// connected comes from `GET /api/v1/candles` (XM8-24): its first page is
// merged at its cut (`instSeq`), older pages go in front.

import { secondsToNs, type Lots, type Ticks } from '../units';

export interface Candle {
  /** Start of the bar, simulated ns since the epoch. */
  readonly t: bigint;
  readonly open: Ticks;
  readonly high: Ticks;
  readonly low: Ticks;
  readonly close: Ticks;
  readonly volume: Lots;
  /** Sum of price times quantity (ticks times lots), for the VWAP. */
  readonly pq: bigint;
  readonly trades: number;
}

export const NS_PER_SECOND = 1_000_000_000n;
/** One-second bars kept per instrument: two hours of simulated time. */
export const BASE_KEPT = 7_200;
/**
 * Bars kept per coarser timeframe series (five pages of the server's
 * 2,000): older pages are read as the chart scrolls back, up to this.
 */
export const FRAME_KEPT = 10_000;
/**
 * Bars a coarser timeframe series reads on its own before the chart
 * scrolls back: enough for the chart and the indicators' warm up.
 */
export const FRAME_AUTO = 500;
/** The timeframes offered, in seconds. */
export const TIMEFRAMES = [1, 5, 15, 60, 300, 900, 3_600, 14_400, 86_400] as const;
export type Timeframe = (typeof TIMEFRAMES)[number];

export function timeframeLabel(s: Timeframe): string {
  if (s < 60) return `${s}s`;
  if (s < 3_600) return `${s / 60}m`;
  if (s < 86_400) return `${s / 3_600}h`;
  return `${s / 86_400}d`;
}

function bucket(t: bigint, width: bigint): bigint {
  return (t / width) * width;
}

function merge(c: Candle, price: Ticks, qty: Lots, last: boolean): Candle {
  return {
    t: c.t,
    open: c.open,
    high: price > c.high ? price : c.high,
    low: price < c.low ? price : c.low,
    close: last ? price : c.close,
    volume: (c.volume + qty) as Lots,
    pq: c.pq + price * qty,
    trades: c.trades + 1,
  };
}

function first(t: bigint, price: Ticks, qty: Lots): Candle {
  return {
    t,
    open: price,
    high: price,
    low: price,
    close: price,
    volume: qty,
    pq: price * qty,
    trades: 1,
  };
}

/** A history page in the store's units (`GET /api/v1/candles`, XM8-24). */
export interface HistoryPage {
  /** Bars of the series' timeframe (one second for the base series), oldest first. */
  readonly bars: readonly Candle[];
  /** Bars before the first one exist. */
  readonly older: boolean;
  /** The instrument's `instSeq` of the last trade in the bars. */
  readonly cut: bigint;
  /**
   * The REST view's own `instSeq` of the instrument (every message counts):
   * below the client's snapshot, the view has not applied that release yet.
   */
  readonly viewSeq: bigint;
  /** The run the page is of. */
  readonly runId?: string;
  /** The series' totals at the cut, from `sinceT`. */
  readonly sinceT: bigint;
  readonly volume: Lots;
  readonly pq: bigint;
}

/** Live trades held for a charted series until its first history page. */
export const EARLY_KEPT = 10_000;

/** Where a series' history stands, for the chart. */
export type HistoryState = 'none' | 'loading' | 'loaded' | 'unavailable';

/** What merging a first page did. */
export type MergeResult = 'merged' | 'stale' | 'behind';

interface Early {
  readonly instSeq: bigint;
  readonly t: bigint;
  readonly price: Ticks;
  readonly qty: Lots;
}

/**
 * One instrument's bars of one timeframe, appended in place: one second
 * by default (the base series), or `seconds` wide.
 */
export class CandleSeries {
  /** The bar width, ns. */
  private readonly width: bigint;
  /** Bars kept at most: the oldest go past it. */
  private readonly kept: number;
  /** Older pages are read on their own while fewer bars than this are held. */
  private readonly auto: number;
  private list: Candle[] = [];
  private shapeN = 0;
  private sum: Totals | null = null;
  /** Bumped when the series starts over: a history answer for an older one is dropped. */
  private gen = 0;
  /** The merged history's cut; `null` until the first page is merged. */
  private cutSeq: bigint | null = null;
  /** Live trades with their `instSeq`, until the first page is merged. */
  private early: Early[] = [];
  /** Older pages exist on the server. */
  private olderLeft = false;
  /** The `instSeq` of the snapshot the live trades start from. */
  private snapshotSeq: bigint | null = null;
  /** A chart shows the series: live trades are kept until the merge. */
  private wanted = false;
  private state: HistoryState = 'none';
  /** The generation a history load is running for, if any. */
  loadingGen: number | null = null;
  /** An older page asked for by the chart is on its way. */
  olderLoading = false;
  /** A history page has been merged since the last `clear` (the bars are the server's). */
  private merged = false;

  constructor(seconds = 1, kept = BASE_KEPT, auto = kept) {
    this.width = secondsToNs(seconds);
    this.kept = kept;
    this.auto = Math.min(auto, kept);
  }

  /** History was merged once (it may be loading again after a restart). */
  hasHistory(): boolean {
    return this.merged;
  }

  /** Where the history stands. */
  historyState(): HistoryState {
    return this.state;
  }

  /**
   * A chart shows the series: keep the live trades until the history is
   * merged (`wantHistory(false)` drops them and the pending load).
   */
  wantHistory(on: boolean): void {
    this.wanted = on;
    if (on || this.cutSeq !== null) return;
    // The buffer goes; a load in flight would merge without it.
    this.early = [];
    this.gen += 1;
    this.state = 'none';
    this.shapeN += 1;
  }

  /** The history of generation `gen` could not be read: given up. */
  unavailable(gen: number): void {
    if (gen !== this.gen || this.cutSeq !== null) return;
    this.state = 'unavailable';
    this.shapeN += 1;
  }

  /** A history load for generation `gen` started. */
  loading(gen: number): void {
    if (gen === this.gen && this.cutSeq === null) this.state = 'loading';
  }

  /** The series' generation: a history load is for one. */
  generation(): number {
    return this.gen;
  }

  /** The history's cut once merged, else `null`. */
  cut(): bigint | null {
    return this.cutSeq;
  }

  /** Older history exists and is read without being asked: fewer bars than `auto` are held. */
  wantsOlder(): boolean {
    return this.hasOlder() && this.list.length < this.auto;
  }

  /** Older history exists and the bars kept have room for it (the chart scrolled back). */
  hasOlder(): boolean {
    return this.cutSeq !== null && this.olderLeft && this.list.length < this.kept;
  }

  /**
   * The live stream starts again (a new snapshot): trades may have been
   * missed, so the history is loaded again. The bars stay shown until it
   * answers.
   */
  restart(snapshotSeq: bigint): void {
    this.gen += 1;
    this.cutSeq = null;
    this.early = [];
    this.olderLeft = false;
    this.snapshotSeq = snapshotSeq;
    this.state = 'none';
    this.shapeN += 1;
  }

  /**
   * The first history page of generation `gen`: its bars, then the live
   * trades after its cut. A trade at or before the cut is in the bars and
   * is not counted again. A page from a view behind this series' snapshot
   * is refused (`behind`): the trades between would be in neither.
   */
  mergeHistory(gen: number, page: HistoryPage): MergeResult {
    if (gen !== this.gen || this.cutSeq !== null) return 'stale';
    if (this.snapshotSeq !== null && page.viewSeq < this.snapshotSeq) return 'behind';
    const early = this.early;
    this.early = [];
    this.list = page.bars.slice(-this.kept);
    this.cutSeq = page.cut;
    this.merged = true;
    this.olderLeft = page.older || page.bars.length > this.kept;
    const head = this.list[0];
    this.sum =
      head === undefined || page.volume === 0n
        ? null
        : {
            firstT: page.sinceT,
            first: (runBars(this.list, page.sinceT)[0] ?? head).open,
            lastT: this.list.at(-1)?.t ?? head.t,
            last: this.list.at(-1)?.close ?? head.close,
            volume: page.volume,
            pq: page.pq,
          };
    for (const e of early) {
      if (e.instSeq > page.cut) this.fold(e.t, e.price, e.qty);
    }
    this.state = 'loaded';
    this.shapeN += 1;
    return 'merged';
  }

  /** An older page of generation `gen`: its bars before the first one held go in front. */
  prependHistory(gen: number, page: HistoryPage): boolean {
    if (gen !== this.gen || this.cutSeq === null) return false;
    const firstT = this.list[0]?.t;
    const before = page.bars.filter((b) => firstT === undefined || b.t < firstT);
    const room = this.kept - this.list.length;
    const taken = room <= 0 ? [] : before.slice(-room);
    this.list = [...taken, ...this.list];
    this.olderLeft = page.older && taken.length === before.length;
    // The change stays the run's: an earlier run's bar is not its open.
    const head = this.sum === null ? undefined : runBars(this.list, this.sum.firstT)[0];
    if (head !== undefined && this.sum !== null) this.sum = { ...this.sum, first: head.open };
    this.shapeN += 1;
    return true;
  }

  bars(): readonly Candle[] {
    return this.list;
  }

  /**
   * Changes whenever a bar other than the newest changes, a bar is
   * inserted before it, or the oldest is dropped: a chart may then not
   * just update its last bar.
   */
  shape(): number {
    return this.shapeN;
  }

  /**
   * Every trade seen since connecting (or the last clear), independent of
   * the bars kept. The run's figures read the base (one second) series'.
   */
  totals(): Totals | null {
    return this.sum;
  }

  clear(): void {
    this.list = [];
    this.merged = false;
    this.sum = null;
    this.gen += 1;
    this.cutSeq = null;
    this.early = [];
    this.olderLeft = false;
    this.snapshotSeq = null;
    this.state = 'none';
    this.shapeN += 1;
  }

  private count(t: bigint, price: Ticks, qty: Lots): void {
    const s = this.sum;
    if (s === null) {
      this.sum = { firstT: t, first: price, lastT: t, last: price, volume: qty, pq: price * qty };
      return;
    }
    this.sum = {
      firstT: t < s.firstT ? t : s.firstT,
      first: t < s.firstT ? price : s.first,
      lastT: t >= s.lastT ? t : s.lastT,
      last: t >= s.lastT ? price : s.last,
      volume: (s.volume + qty) as Lots,
      pq: s.pq + price * qty,
    };
  }

  /**
   * Add one live trade at simulated time `t`. With its `instSeq`, a trade
   * the merged history already holds is skipped, and one before the
   * history is merged is also kept to be replayed after the cut.
   */
  add(t: bigint, price: Ticks, qty: Lots, instSeq?: bigint): void {
    if (instSeq !== undefined) {
      if (this.cutSeq !== null && instSeq <= this.cutSeq) return;
      if (this.cutSeq === null && this.wanted && this.early.length < EARLY_KEPT) {
        this.early.push({ instSeq, t, price, qty });
      }
    }
    this.fold(t, price, qty);
  }

  private fold(t: bigint, price: Ticks, qty: Lots): void {
    this.count(t, price, qty);
    const b = bucket(t, this.width);
    const last = this.list.at(-1);
    if (last === undefined || b > last.t) {
      this.list.push(first(b, price, qty));
      this.trim();
      return;
    }
    if (b === last.t) {
      this.list[this.list.length - 1] = merge(last, price, qty, true);
      return;
    }
    // A trade older than the newest bar (not expected: the feed is in
    // order). It counts in its own bar and does not move the close.
    let lo = 0;
    let hi = this.list.length - 1;
    while (lo <= hi) {
      const mid = (lo + hi) >> 1;
      const c = this.list[mid] as Candle;
      if (c.t === b) {
        this.list[mid] = merge(c, price, qty, false);
        this.shapeN += 1;
        return;
      }
      if (c.t < b) lo = mid + 1;
      else hi = mid - 1;
    }
    // Older than every bar kept, with the list full: it would be dropped at once.
    if (lo === 0 && this.list.length >= this.kept) return;
    this.list.splice(lo, 0, first(b, price, qty));
    this.shapeN += 1;
    this.trim();
  }

  /** Keep at most `kept` bars, dropping the oldest. */
  private trim(): void {
    if (this.list.length <= this.kept) return;
    this.list.splice(0, this.list.length - this.kept);
    this.shapeN += 1;
  }
}

/**
 * Running totals kept apart from the trimmed bars: of the run once the
 * history is merged (from its `sinceT`), else of the trades seen.
 */
export interface Totals {
  /** The run's first trade time once the history is merged, else the first seen. */
  readonly firstT: bigint;
  /**
   * The open of the run's oldest bar held: it moves back as older pages
   * arrive, never past the run's start (earlier runs' bars are not the
   * run's).
   */
  readonly first: Ticks;
  readonly lastT: bigint;
  readonly last: Ticks;
  readonly volume: Lots;
  /** Sum of price times quantity, for the run's VWAP. */
  readonly pq: bigint;
}

/**
 * The run's own bars (XM9-M1b): those from the second of its first trade,
 * `firstT` (undefined: none yet, QA N74). Bars of earlier runs, held from
 * the history store, are left out of the run's figures (the VWAP, the change).
 */
export function runBars(base: readonly Candle[], firstT: bigint | undefined): readonly Candle[] {
  if (firstT === undefined) return [];
  const from = bucket(firstT, secondsToNs(1));
  const i = base.findIndex((c) => c.t >= from);
  return i < 0 ? [] : base.slice(i);
}

/** The start of the `seconds` wide bar that holds simulated time `t`. */
export function bucketOf(t: bigint, seconds: number): bigint {
  return bucket(t, secondsToNs(seconds));
}

/** Bars of `seconds` from one-second bars (in time order). */
export function aggregate(base: readonly Candle[], seconds: number): Candle[] {
  if (seconds <= 1) return base.slice();
  const width = secondsToNs(seconds);
  const out: Candle[] = [];
  for (const c of base) {
    const b = bucket(c.t, width);
    const last = out.at(-1);
    if (last?.t !== b) {
      out.push({ ...c, t: b });
      continue;
    }
    out[out.length - 1] = {
      t: b,
      open: last.open,
      high: c.high > last.high ? c.high : last.high,
      low: c.low < last.low ? c.low : last.low,
      close: c.close,
      volume: (last.volume + c.volume) as Lots,
      pq: last.pq + c.pq,
      trades: last.trades + c.trades,
    };
  }
  return out;
}

/** The candle that covers simulated time `t`, if any (binary search). */
export function candleAt(bars: readonly Candle[], t: bigint): Candle | undefined {
  let lo = 0;
  let hi = bars.length - 1;
  let found: Candle | undefined;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    const c = bars[mid] as Candle;
    if (c.t <= t) {
      found = c;
      lo = mid + 1;
    } else hi = mid - 1;
  }
  return found;
}
