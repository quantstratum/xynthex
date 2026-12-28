// The market data store (ADR 0015 decision 2; gateway.md 13.7).
//
// Plain TypeScript, no React and no DOM: it runs headless in Node for gate
// item 7. State is normalised and keyed by instrument id; a message for
// instrument `i` notifies only the subscribers of `i`. The store applies
// every message on arrival; views may coalesce their notifications.
//
// A view is never shown `live` unless it is: a snapshot assembled from
// parts in order, a subscription the server accepted, a stream the client
// still watches, in the run the client is connected to.

import { compareDecimal, parseU32, type Lots, type PublishedDecimal, type Ticks } from '../units';
import type {
  InstrumentDefinition,
  InstrumentId,
  Kind,
  Level,
  PreviousRun,
  PutCall,
  Scope,
  ServerMessage,
  Side,
  Status,
  Unknown,
} from '../wire/messages';
import { Book, type BookLevel, type PlacedLevel } from './book';
import { CandleSeries, FRAME_AUTO, FRAME_KEPT, type Candle, type HistoryPage } from './candles';

/** One read of a history page: the page, a failure worth a retry, or an unknown instrument. */
export type HistoryRead =
  | { readonly kind: 'page'; readonly page: HistoryPage }
  | { readonly kind: 'retry' }
  | { readonly kind: 'missing' };

/**
 * One page of an instrument's candle history, bars of `tf` seconds (one
 * by default), the newest of those before `to` (or of all, with `null`).
 */
export type HistorySource = (
  id: InstrumentId,
  to: bigint | null,
  tf?: number,
) => Promise<HistoryRead>;

/** The first wait after a failed history read; doubled per failure up to the cap. */
export const HISTORY_BACKOFF_MS = 500;
export const HISTORY_BACKOFF_MAX_MS = 10_000;
/** 404s in a row before a history is unavailable (a listing the REST view has not applied yet). */
export const HISTORY_MISSING_TRIES = 5;
import type { Phase } from '../wire/messages';

/** Connection state of the market data stream; `disconnected` wins. */
export type Connection = 'disconnected' | 'connecting' | 'open';
/**
 * A subscription's state (13.7): `idle` when not watched, `error` when the
 * server refused it or sent what the client cannot apply.
 */
export type SyncState = 'idle' | 'syncing' | 'live' | 'error';
/** What a view shows: the connection wins over the subscription. */
export type StreamState = 'disconnected' | SyncState;

export interface Instrument {
  readonly id: InstrumentId;
  readonly symbol: string;
  readonly kind: Kind | Unknown;
  readonly tick: PublishedDecimal;
  readonly lot: PublishedDecimal;
  readonly contractSize: PublishedDecimal;
  readonly minQty: Lots;
  readonly maxQty: Lots;
  readonly expiry: bigint;
  readonly strike: PublishedDecimal;
  readonly putCall: PutCall | Unknown;
  readonly status: Status | Unknown;
  /** The base asset (the quantity's unit), from the definition. */
  readonly underlying?: string;
  /** The quote asset (the price's unit), from the definition. */
  readonly quote?: string;
  /** A dated instrument's settlement window, simulated ns (XM8-16). */
  readonly settlementWindow?: bigint;
}

export interface TradeView {
  readonly tradeId: bigint;
  readonly eventT: bigint;
  readonly price: Ticks;
  readonly qty: Lots;
  readonly takerSide: Side | Unknown;
}

interface PendingSnapshot {
  readonly book: Book;
  readonly instSeq: bigint;
  nextPart: number;
}

interface InstrumentState {
  book: Book;
  /** `null` until a snapshot or a definition under `all` sets it. */
  instSeq: bigint | null;
  sync: SyncState;
  /** Why the state is `error`. */
  error: string | null;
  pending: PendingSnapshot | null;
  trades: TradeView[];
  /** One-second OHLCV bars from the trades seen (XM8-02). */
  candles: CandleSeries;
  /**
   * The coarser timeframes a chart showed, by width in seconds: each read
   * from the server at its own timeframe and fed the same live trades.
   */
  frames: Map<number, CandleSeries>;
  mark: PublishedDecimal | null;
  /** Open interest in lots at the last mark release (XM8-14), when the server sends it. */
  openInterest: bigint | null;
  funding: FundingView | null;
  /** A perpetual's predicted funding from its last mark (gateway.md 13.8.2), when sent. */
  predicted: PredictedFundingView | null;
  markSeries: Point[];
  fundingSeries: Point[];
}

/** The last funding record of a perpetual, as published. */
export interface FundingView {
  readonly eventT: bigint;
  readonly rate: PublishedDecimal;
  readonly premium: PublishedDecimal;
  readonly interest: PublishedDecimal;
  readonly mark: PublishedDecimal;
}

/** A perpetual's predicted funding, as its last mark carried it. */
export interface PredictedFundingView {
  readonly rate: PublishedDecimal;
  readonly premium: PublishedDecimal;
  readonly interest: PublishedDecimal;
  /** The next funding instant (simulated ns). */
  readonly nextFundingT: bigint;
  /** The release of the mark that carried it. */
  readonly releaseT: bigint;
}

/** A point of a charted series: simulated time and the published value. */
export interface Point {
  readonly t: bigint;
  readonly value: PublishedDecimal;
}

/** The run status of section 3.3: wall values, never simulated time. */
export interface RunView {
  readonly k: PublishedDecimal;
  readonly lagNs: bigint;
  readonly lateCount: bigint;
  readonly sealed: boolean;
  /** The run's phase (XM8-BE1): `starting`, `live`, `sealing`, `ended`, or absent from older gateways. */
  readonly phase?: Phase;
  /** The simulated time the run has reached (ns). */
  readonly t?: bigint;
  /** Simulated start instant (ns). */
  readonly startT?: bigint;
  /** The planned end instant (simulated ns). */
  readonly endT?: bigint;
  /** Wall time (Unix ns) the run started taking inputs; shown apart from simulated time. */
  readonly startWall?: bigint;
  /** Wall time (Unix ns) the run ended, or the estimate of its end. */
  readonly endWall?: bigint;
  /** The run before this one and its verification (XM8-21). */
  readonly previous?: PreviousRun;
  /** The past runs whose verification failed, and those not verifiable. */
  readonly verifyMismatch?: number;
  readonly verifyUnverifiable?: number;
}

/** A contract's first mark seen in this run, and its expiry's forward at that moment (null if none yet). */
export interface FirstMark extends Point {
  readonly forward: PublishedDecimal | null;
}

/** A resubscription the client must send after a gap (13.7). */
export interface Resync {
  readonly scope: Scope;
  readonly instruments?: readonly InstrumentId[];
}

export const TRADES_KEPT = 200;
/** Points kept per charted series (ADR 0015 decision 4: a bounded buffer). */
export const SERIES_KEPT = 2_000;

function push(series: Point[], p: Point): void {
  series.push(p);
  if (series.length > SERIES_KEPT) series.splice(0, series.length - SERIES_KEPT);
}

type Listener = () => void;

export class MarketStore {
  private historySource: HistorySource | null = null;
  /** Timeframes a chart wants for an instrument the store has no state for yet (`wantCandleHistory`). */
  private readonly earlyWants = new Map<InstrumentId, Set<number>>();
  private historyWait: (ms: number) => Promise<void> = (ms) =>
    new Promise((resolve) => {
      setTimeout(resolve, ms);
    });
  private connection: Connection = 'disconnected';
  private readonly instruments = new Map<InstrumentId, Instrument>();
  /** The instruments by symbol: what a route names, since ids are run-local. */
  private readonly symbols = new Map<string, Instrument>();
  private readonly state = new Map<InstrumentId, InstrumentState>();
  private defSeq: bigint | null = null;
  private defSync: SyncState = 'idle';
  private refSeq: bigint | null = null;
  private refSync: SyncState = 'idle';
  private index: { value: PublishedDecimal; stale: boolean; eventT: bigint } | null = null;
  private allScope = false;
  /** A `definitions` or `all` subscription exists: `defSeq` is contiguous. */
  private listScope = false;
  /** Under `instruments` only: the last `defSeq` applied per instrument (13.7). */
  private readonly defSeqOf = new Map<InstrumentId, bigint>();
  private lastFeedSeq: bigint | null = null;
  private lagNs: bigint | null = null;
  private run: RunView | null = null;
  private simTime: bigint | null = null;
  private endedAt: bigint | null = null;
  private readonly indexSeries: Point[] = [];
  private readonly forwards = new Map<bigint, Point>();
  /** The settlement price of each expiry settled in this run, as far as this client knows. */
  private readonly settlements = new Map<bigint, PublishedDecimal>();
  /** The first mark seen of each instrument in this run (one per instrument: bounded by the listing). */
  private readonly firstMarks = new Map<InstrumentId, FirstMark>();
  private ended = false;
  private readonly listeners = new Map<string, Set<Listener>>();
  private readonly versions = new Map<string, number>();
  private readonly shownState = new Map<string, string>();
  private sortedCache: readonly Instrument[] | null = null;

  constructor(private readonly onResync: (r: Resync) => void = () => undefined) {}

  // ----- subscriptions of views (keyed) -----

  subscribe(key: string, listener: Listener): () => void {
    let set = this.listeners.get(key);
    if (!set) {
      set = new Set();
      this.listeners.set(key, set);
    }
    set.add(listener);
    return () => set.delete(listener);
  }

  /** A number that changes whenever `key` changes (for `useSyncExternalStore`). */
  version(key: string): number {
    return this.versions.get(key) ?? 0;
  }

  /** Tell the views of `key` that something they show changed (a fault cleared). */
  touch(key: string): void {
    this.notify(key);
  }

  private notify(key: string): void {
    this.versions.set(key, this.version(key) + 1);
    for (const l of this.listeners.get(key) ?? []) l();
    // `state:<id>` changes only with the instrument's stream state or error,
    // so a view of the state (the App) does not re-render on every delta.
    if (key.startsWith('book:')) {
      const id = key.slice(5);
      const s = this.state.get(parseU32(id) ?? -1);
      const now = `${this.connection}/${s?.sync ?? 'idle'}/${s?.error ?? ''}`;
      if (this.shownState.get(id) !== now) {
        this.shownState.set(id, now);
        this.notify(`state:${id}`);
      }
    }
  }

  // ----- reads -----

  connectionState(): Connection {
    return this.connection;
  }

  /** The state a view shows for an instrument (13.7). */
  instrumentState(id: InstrumentId): StreamState {
    if (this.connection !== 'open') return 'disconnected';
    return this.state.get(id)?.sync ?? 'idle';
  }

  /** Why an instrument's state is `error`, if it is. */
  instrumentError(id: InstrumentId): string | null {
    return this.state.get(id)?.error ?? null;
  }

  definitionsState(): StreamState {
    return this.connection !== 'open' ? 'disconnected' : this.defSync;
  }

  referenceState(): StreamState {
    return this.connection !== 'open' ? 'disconnected' : this.refSync;
  }

  /** The run has ended (`runEnded`): nothing more will come. */
  runEnded(): boolean {
    return this.ended;
  }

  /** The simulated time when `runEnded` arrived (the last release seen), or `null`. */
  runEndedAt(): bigint | null {
    return this.endedAt;
  }

  instrument(id: InstrumentId): Instrument | undefined {
    return this.instruments.get(id);
  }

  /** The instrument this run lists under `symbol`. */
  instrumentBySymbol(symbol: string): Instrument | undefined {
    return this.symbols.get(symbol);
  }

  /** Every listed instrument, by product then expiry, strike, call before put. */
  instrumentList(): readonly Instrument[] {
    this.sortedCache ??= [...this.instruments.values()].sort(compareInstruments);
    return this.sortedCache;
  }

  book(id: InstrumentId): Book | undefined {
    const s = this.state.get(id);
    return s && s.instSeq !== null && s.sync === 'live' ? s.book : undefined;
  }

  /**
   * The last book held, live or not: through a disconnect, a gap, an
   * unsolicited snapshot or the seal it stays as it was, for the views to
   * show dimmed and marked stale; a new snapshot replaces it at its last
   * part, a new run's welcome drops it (`reset`), an error clears it.
   * Orders use `book` and `top`, which are live only.
   */
  heldBook(id: InstrumentId): Book | undefined {
    const s = this.state.get(id);
    if (s === undefined || s.sync === 'error' || s.sync === 'idle') return undefined;
    return s.instSeq !== null || s.book.bids.length > 0 || s.book.asks.length > 0
      ? s.book
      : undefined;
  }

  /** `top` of the held book (the views' spread and mid, live or stale). */
  heldTop(id: InstrumentId): { bid: BookLevel | null; ask: BookLevel | null } | null {
    const b = this.heldBook(id);
    return b ? { bid: b.bids[0] ?? null, ask: b.asks[0] ?? null } : null;
  }

  /** The held book is not live: the views dim it and say STALE. */
  bookStale(id: InstrumentId): boolean {
    return this.connection !== 'open' || this.state.get(id)?.sync !== 'live';
  }

  instSeq(id: InstrumentId): bigint | null {
    return this.state.get(id)?.instSeq ?? null;
  }

  trades(id: InstrumentId): readonly TradeView[] {
    return this.state.get(id)?.trades ?? [];
  }

  /** One-second candles from the trades seen since the client connected (notified as `trades:<id>`). */
  candles(id: InstrumentId): readonly Candle[] {
    return this.state.get(id)?.candles.bars() ?? [];
  }

  /**
   * The candle series itself: its shape counter and running totals
   * (notified as `trades:<id>`). With `tf` above one second, that
   * timeframe's own series, once a chart wanted it.
   */
  candleSeries(id: InstrumentId, tf = 1): CandleSeries | undefined {
    const s = this.state.get(id);
    return tf <= 1 ? s?.candles : s?.frames.get(tf);
  }

  /** Where candle history pages come from, and how to wait between tries (the market client sets them; XM8-24). */
  setHistorySource(source: HistorySource | null, wait?: (ms: number) => Promise<void>): void {
    this.historySource = source;
    if (wait) this.historyWait = wait;
  }

  /**
   * A chart shows `id` (or stops): its live trades are kept until the
   * history merges. With `tf` above one second, that timeframe's series
   * too, made on first want: it starts from the instrument's current
   * `instSeq` (a page from a view behind it is asked again), so the live
   * trades it did not see are in its history.
   */
  wantCandleHistory(id: InstrumentId, on: boolean, tf = 1): void {
    const s = this.state.get(id);
    if (!s) {
      // Asked before the instrument's first message (a chart switched to
      // it): kept, and applied when its state is made, so the timeframe
      // gets its own series and history rather than the one second bars'.
      const early = this.earlyWants.get(id) ?? new Set<number>();
      if (on) early.add(tf);
      else early.delete(tf);
      if (early.size > 0) this.earlyWants.set(id, early);
      else this.earlyWants.delete(id);
      return;
    }
    s.candles.wantHistory(on);
    if (tf > 1) {
      let frame = s.frames.get(tf);
      if (frame === undefined && on) {
        frame = new CandleSeries(tf, FRAME_KEPT, FRAME_AUTO);
        if (s.instSeq !== null) frame.restart(s.instSeq);
        s.frames.set(tf, frame);
      }
      frame?.wantHistory(on);
    }
    this.notify(`trades:${id}`);
  }

  /**
   * Loads `id`'s candle history: the one second series', and with `tf`
   * above one second that timeframe's series' too (`loadSeries`).
   */
  async loadCandleHistory(id: InstrumentId, tf = 1): Promise<void> {
    const s = this.state.get(id);
    if (s === undefined) return;
    const frame = tf > 1 ? s.frames.get(tf) : undefined;
    await Promise.all([
      this.loadSeries(id, s.candles, 1),
      frame === undefined ? undefined : this.loadSeries(id, frame, tf),
    ]);
  }

  /**
   * The chart scrolled back to the oldest bars of `tf`: one older page,
   * if the server has one and the series has room. One at a time per
   * series; a failed read is left for the next scroll.
   */
  async loadOlderCandles(id: InstrumentId, tf = 1): Promise<void> {
    const source = this.historySource;
    const series = this.candleSeries(id, tf);
    if (source === null || series === undefined || !series.hasOlder()) return;
    if (series.olderLoading) return;
    const gen = series.generation();
    const to = series.bars()[0]?.t;
    if (to === undefined) return;
    series.olderLoading = true;
    try {
      const r = await source(id, to, tf);
      if (r.kind === 'page' && series.prependHistory(gen, r.page)) this.notify(`trades:${id}`);
    } finally {
      series.olderLoading = false;
    }
  }

  /**
   * Loads one of `id`'s candle series (bars of `tf` seconds) for its
   * current generation: the newest page first (merged at its cut and
   * shown), then older pages in front while the series reads them on its
   * own (`wantsOlder`: the base series until full, a coarser one up to
   * `FRAME_AUTO` bars; the chart asks for more as it scrolls). A failed read is tried again with a
   * capped backoff while the generation is current; an unknown instrument
   * (a listing the REST view has not applied yet) a few times, then the
   * series says `unavailable`. A page from a view behind the snapshot is
   * asked again. One load per series and generation.
   */
  private async loadSeries(id: InstrumentId, series: CandleSeries, tf: number): Promise<void> {
    const source = this.historySource;
    if (source === null || series.cut() !== null) return;
    const gen = series.generation();
    // Before the first snapshot the next one starts a new generation:
    // load at generation 0 only when none is coming (the run ended).
    if (gen === 0 && !this.ended) return;
    if (series.loadingGen === gen) return;
    series.loadingGen = gen;
    series.loading(gen);
    this.notify(`trades:${id}`);
    const current = () => series.generation() === gen;
    let tries = 0;
    let missing = 0;
    const backoff = () =>
      this.historyWait(Math.min(HISTORY_BACKOFF_MS * 2 ** tries++, HISTORY_BACKOFF_MAX_MS));
    try {
      for (;;) {
        const r = await source(id, null, tf);
        if (!current()) return;
        if (r.kind === 'page') {
          const merged = series.mergeHistory(gen, r.page);
          if (merged === 'merged') break;
          if (merged === 'stale') return;
        } else if (r.kind === 'missing' && ++missing > HISTORY_MISSING_TRIES) {
          series.unavailable(gen);
          this.notify(`trades:${id}`);
          return;
        }
        await backoff();
        if (!current()) return;
      }
      this.notify(`trades:${id}`);
      tries = 0;
      while (series.wantsOlder() && current()) {
        const to = series.bars()[0]?.t;
        if (to === undefined) return;
        const r = await source(id, to, tf);
        if (!current()) return;
        if (r.kind === 'page') {
          if (!series.prependHistory(gen, r.page)) return;
          this.notify(`trades:${id}`);
          tries = 0;
          continue;
        }
        // The newest bars are shown: older ones are not worth a wait loop
        // on an instrument the view no longer knows.
        if (r.kind === 'missing') return;
        await backoff();
      }
    } finally {
      if (series.loadingGen === gen) series.loadingGen = null;
    }
  }

  /** The first mark this client saw of `id` in this run, with the forward of then (kept through unwatching). */
  firstMark(id: InstrumentId): FirstMark | null {
    return this.firstMarks.get(id) ?? null;
  }

  mark(id: InstrumentId): PublishedDecimal | null {
    return this.state.get(id)?.mark ?? null;
  }

  /** Open interest in lots of `id` at its last mark (XM8-14), `null` until one carries it. */
  openInterest(id: InstrumentId): bigint | null {
    return this.state.get(id)?.openInterest ?? null;
  }

  indexValue(): { value: PublishedDecimal; stale: boolean; eventT: bigint } | null {
    return this.index;
  }

  feedSeq(): bigint | null {
    return this.lastFeedSeq;
  }

  /** Wall lag in ns, shown apart from simulated time (XM4-18). */
  lag(): bigint | null {
    return this.lagNs;
  }

  /** The run status (wall values), or `null` before the first notice. */
  runStatus(): RunView | null {
    return this.run;
  }

  /** The simulated time of the last release seen (`releaseT`). */
  simulatedTime(): bigint | null {
    return this.simTime;
  }

  funding(id: InstrumentId): FundingView | null {
    return this.state.get(id)?.funding ?? null;
  }

  /** A perpetual's predicted funding from its last mark, or `null` (gateway.md 13.8.2). */
  predictedFunding(id: InstrumentId): PredictedFundingView | null {
    return this.state.get(id)?.predicted ?? null;
  }

  /** The live option forwards, by expiry. */
  forward(expiry: bigint): Point | null {
    return this.forwards.get(expiry) ?? null;
  }

  /** The price an expiry settled at, or `null` (live, or not known yet). */
  settlement(expiry: bigint): PublishedDecimal | null {
    return this.settlements.get(expiry) ?? null;
  }

  /** What places an expiry's strikes: the price it settled at, or its live forward. */
  strikeCentre(expiry: bigint): PublishedDecimal | null {
    return this.settlement(expiry) ?? this.forward(expiry)?.value ?? null;
  }

  /** An expiry's settlement price: it has no forward any more (QA N158). */
  settle(expiry: bigint, price: PublishedDecimal): void {
    this.settlements.set(expiry, price);
    this.forwards.delete(expiry);
    this.notify('reference');
  }

  indexHistory(): readonly Point[] {
    return this.indexSeries;
  }

  markHistory(id: InstrumentId): readonly Point[] {
    return this.state.get(id)?.markSeries ?? [];
  }

  fundingHistory(id: InstrumentId): readonly Point[] {
    return this.state.get(id)?.fundingSeries ?? [];
  }

  /** The best bid and ask of a held, live book. */
  top(id: InstrumentId): { bid: BookLevel | null; ask: BookLevel | null } | null {
    const b = this.book(id);
    return b ? { bid: b.bids[0] ?? null, ask: b.asks[0] ?? null } : null;
  }

  // ----- the client drives these -----

  setConnection(c: Connection): void {
    if (c === this.connection) return;
    this.connection = c;
    if (c !== 'open') {
      // A reconnect replays the subscriptions; every snapshot comes again.
      for (const s of this.state.values()) {
        if (s.sync === 'idle') continue;
        s.sync = 'syncing';
        s.error = null;
        s.pending = null;
      }
      if (this.defSync !== 'idle') this.defSync = 'syncing';
      if (this.refSync !== 'idle') this.refSync = 'syncing';
      this.defSeq = null;
      this.refSeq = null;
      // The list sent after a reconnect is authoritative: the per instrument
      // guard starts again from it.
      this.defSeqOf.clear();
    }
    this.notifyAll();
  }

  /**
   * A welcome from another run (another `runId`): nothing held belongs to
   * it. Everything is dropped; the subscriptions are replayed.
   */
  reset(): void {
    const held = [...this.state.keys()];
    this.firstMarks.clear();
    this.instruments.clear();
    this.symbols.clear();
    this.state.clear();
    // The remembered stream states belong to the old run (N3 of !98).
    this.shownState.clear();
    this.defSeqOf.clear();
    this.defSeq = null;
    this.refSeq = null;
    this.index = null;
    this.lastFeedSeq = null;
    this.lagNs = null;
    this.run = null;
    this.simTime = null;
    this.indexSeries.length = 0;
    this.forwards.clear();
    this.settlements.clear();
    this.ended = false;
    this.endedAt = null;
    this.sortedCache = null;
    this.defSync = this.listScope ? 'syncing' : 'idle';
    this.refSync = this.refSync === 'idle' ? 'idle' : 'syncing';
    this.notifyAll();
    for (const id of held) {
      this.notify(`book:${id}`);
      this.notify(`state:${id}`);
    }
  }

  private notifyAll(): void {
    this.notify('connection');
    this.notify('instruments');
    this.notify('reference');
    this.notify('run');
    for (const id of this.state.keys()) this.notify(`book:${id}`);
  }

  /** The client subscribed to `scope` (the snapshots follow). */
  subscribed(scope: Scope, instruments: readonly InstrumentId[] = []): void {
    if (scope === 'all') this.allScope = true;
    if (scope === 'definitions' || scope === 'all') {
      this.listScope = true;
      this.defSync = 'syncing';
      this.defSeq = null;
      this.notify('instruments');
    }
    if (scope === 'reference') {
      this.refSync = 'syncing';
      this.refSeq = null;
      this.notify('reference');
    }
    for (const id of instruments) {
      const s = this.entry(id);
      s.sync = 'syncing';
      s.error = null;
      s.pending = null;
      this.notify(`book:${id}`);
    }
  }

  /** The client stopped watching an instrument: it leaves `live` and its book goes. */
  forget(id: InstrumentId): void {
    const s = this.state.get(id);
    if (!s) return;
    s.sync = 'idle';
    s.error = null;
    s.instSeq = null;
    s.pending = null;
    s.book.clear();
    s.trades.length = 0;
    s.candles.clear();
    s.frames.clear();
    s.mark = null;
    s.funding = null;
    s.predicted = null;
    s.markSeries.length = 0;
    s.fundingSeries.length = 0;
    this.notify(`book:${id}`);
  }

  /** The server refused a subscription (`error` with the request's `id`). */
  rejected(scope: Scope, instruments: readonly InstrumentId[], reason: string): void {
    if (scope === 'definitions' || scope === 'all') {
      this.defSync = 'error';
      this.notify('instruments');
    }
    if (scope === 'reference') {
      this.refSync = 'error';
      this.notify('reference');
    }
    for (const id of instruments) this.fail(id, reason);
  }

  /** The run ended (`runEnded`). */
  endRun(): void {
    if (!this.ended) this.endedAt = this.simTime;
    this.ended = true;
    this.notify('run');
  }

  private fail(id: InstrumentId, reason: string): void {
    const s = this.entry(id);
    s.sync = 'error';
    s.error = reason;
    s.instSeq = null;
    s.pending = null;
    s.book.clear();
    this.notify(`book:${id}`);
  }

  /** The end of the instrument list (`definitionsEnd`, gateway.md 13.4). */
  private listEnd(defSeq: bigint): void {
    this.defSeq = defSeq;
    this.defSync = 'live';
    this.notify('instruments');
  }

  private entry(id: InstrumentId): InstrumentState {
    let s = this.state.get(id);
    if (!s) {
      s = {
        book: new Book(),
        instSeq: null,
        sync: 'idle',
        error: null,
        pending: null,
        trades: [],
        candles: new CandleSeries(),
        frames: new Map(),
        mark: null,
        openInterest: null,
        funding: null,
        predicted: null,
        markSeries: [],
        fundingSeries: [],
      };
      this.state.set(id, s);
      const early = this.earlyWants.get(id);
      if (early !== undefined) {
        this.earlyWants.delete(id);
        for (const tf of early) this.wantCandleHistory(id, true, tf);
      }
    }
    return s;
  }

  private gap(id: InstrumentId): void {
    const s = this.entry(id);
    s.sync = 'syncing';
    s.instSeq = null;
    s.pending = null;
    // The book is held (stale) until the new snapshot's last part replaces
    // it; no delta applies while `instSeq` is null.
    this.notify(`book:${id}`);
    this.onResync({ scope: 'instruments', instruments: [id] });
  }

  /**
   * Check an instrument message's `instSeq`: true to apply, false to drop
   * (a duplicate, an unwatched instrument, or no snapshot yet); a gap
   * starts a resync.
   */
  private accept(id: InstrumentId, instSeq: bigint): boolean {
    const s = this.state.get(id);
    if (!s || s.instSeq === null || s.sync !== 'live') return false;
    if (instSeq <= s.instSeq) return false;
    if (instSeq !== s.instSeq + 1n) {
      this.gap(id);
      return false;
    }
    s.instSeq = instSeq;
    return true;
  }

  /**
   * A mark or funding message: as `accept`, and one at the held `instSeq`
   * is the instrument's last mark or funding rate that a snapshot sends
   * right after its book (13.8.2): applied without moving the counter.
   */
  private acceptValue(id: InstrumentId, instSeq: bigint): boolean {
    const s = this.state.get(id);
    if (s && s.instSeq !== null && s.sync === 'live' && instSeq === s.instSeq) return true;
    return this.accept(id, instSeq);
  }

  /**
   * `defSeq` rules (13.7). A definition is full state, so one at or below
   * the counter is applied again (an instrument subscription re-sends it)
   * without moving the counter; a status at or below it is old and dropped.
   */
  private acceptDef(defSeq: bigint, id: InstrumentId, definition: boolean): boolean {
    // Per instrument, never go back: a message older than the last one
    // applied to this instrument is dropped (a duplicate old definition
    // must not move a status back); a definition re-sent at the same
    // `defSeq` applies again (full state).
    const held = this.defSeqOf.get(id);
    if (held !== undefined && (defSeq < held || (defSeq === held && !definition))) return false;
    // Under `instruments` only, a subscriber sees its own instruments'
    // messages, so `defSeq` jumps; never resync on a jump.
    const ok = this.listScope ? this.acceptListDef(defSeq, definition) : true;
    if (ok && (held === undefined || defSeq > held)) this.defSeqOf.set(id, defSeq);
    return ok;
  }

  /** The list's `defSeq` counter (`definitions` or `all`), checked for gaps. */
  private acceptListDef(defSeq: bigint, definition: boolean): boolean {
    if (this.defSync !== 'live' || this.defSeq === null) {
      // The list snapshot, before `definitionsEnd`: full state, harmless again.
      return definition || this.defSeq === null || defSeq > this.defSeq;
    }
    if (defSeq <= this.defSeq) return definition;
    if (defSeq !== this.defSeq + 1n) {
      this.defSync = 'syncing';
      this.defSeq = null;
      this.notify('instruments');
      this.onResync({ scope: this.allScope ? 'all' : 'definitions' });
      return false;
    }
    this.defSeq = defSeq;
    return true;
  }

  private acceptRef(refSeq: bigint): boolean {
    if (this.refSeq === null || this.refSync !== 'live') return false;
    if (refSeq <= this.refSeq) return false;
    if (refSeq !== this.refSeq + 1n) {
      this.refSeq = null;
      this.refSync = 'syncing';
      this.notify('reference');
      this.onResync({ scope: 'reference' });
      return false;
    }
    this.refSeq = refSeq;
    return true;
  }

  private define(m: InstrumentDefinition): void {
    const was = this.instruments.get(m.instrument);
    const known = was !== undefined;
    if (was !== undefined && this.symbols.get(was.symbol) === was) this.symbols.delete(was.symbol);
    const instrument: Instrument = {
      id: m.instrument,
      symbol: m.symbol,
      kind: m.kind,
      tick: m.tick,
      lot: m.lot,
      contractSize: m.contractSize,
      minQty: m.minQty,
      maxQty: m.maxQty,
      expiry: m.expiry,
      strike: m.strike,
      putCall: m.putCall,
      status: m.status,
      underlying: m.underlying,
      quote: m.quote,
      ...(m.settlementWindow === undefined ? {} : { settlementWindow: m.settlementWindow }),
    };
    this.instruments.set(m.instrument, instrument);
    this.symbols.set(m.symbol, instrument);
    this.sortedCache = null;
    // A definition implies an empty book at instSeq 0 (13.2): a new listing
    // under `all` is live with no snapshot.
    if (!known && this.allScope && this.defSync === 'live') {
      const s = this.entry(m.instrument);
      if (s.instSeq === null) {
        s.book.clear();
        s.instSeq = 0n;
        s.sync = 'live';
        this.notify(`book:${m.instrument}`);
      }
    }
    this.notify(`instrument:${m.instrument}`);
    this.notify('instruments');
  }

  /** Levels with a side the client does not know cannot be placed (13.8.1). */
  private placeable(id: InstrumentId, levels: readonly Level[]): boolean {
    const odd = levels.find((l) => typeof l.side !== 'string');
    if (odd === undefined) return true;
    this.fail(id, `unknown side ${typeof odd.side === 'string' ? odd.side : odd.side.unknown}`);
    return false;
  }

  /** Apply one decoded server message. */
  apply(m: ServerMessage): void {
    if ('feedSeq' in m) this.lastFeedSeq = m.feedSeq;
    if ('releaseT' in m && (this.simTime === null || m.releaseT > this.simTime)) {
      this.simTime = m.releaseT;
      this.notify('clock');
    }
    switch (m.type) {
      case 'instrumentDefinition':
        if (this.acceptDef(m.defSeq, m.instrument, true)) this.define(m);
        return;
      case 'instrumentStatus': {
        if (!this.acceptDef(m.defSeq, m.instrument, false)) return;
        const i = this.instruments.get(m.instrument);
        if (i) {
          const next = { ...i, status: m.status };
          this.instruments.set(m.instrument, next);
          this.symbols.set(i.symbol, next);
          this.sortedCache = null;
          this.notify(`instrument:${m.instrument}`);
          this.notify('instruments');
        }
        return;
      }
      case 'bookSnapshot': {
        // Only for a subscription the client holds: an instrument it waits
        // on, or any instrument under `all`.
        let s = this.state.get(m.instrument);
        if (!s && this.allScope) {
          s = this.entry(m.instrument);
          s.sync = 'syncing';
        }
        // A complete snapshot also clears an `error` (13.8.1: "in error until
        // a resync"); one that carries the bad level again fails again.
        if (!s || (s.sync === 'idle' && !this.allScope)) return;
        if (s.sync !== 'syncing') {
          // An unsolicited snapshot on a live instrument: the views leave
          // `live` now, not at the last part (N2 of !98).
          s.sync = 'syncing';
          s.instSeq = null;
          this.notify(`book:${m.instrument}`);
        }
        // Parts come as 0, 1, 2, ... of one snapshot (one instSeq); anything
        // else is discarded and the instrument resyncs.
        if (m.part === 0) {
          s.pending = { book: new Book(), instSeq: m.instSeq, nextPart: 0 };
        }
        const p = s.pending;
        if (p?.nextPart !== m.part || p.instSeq !== m.instSeq) {
          this.gap(m.instrument);
          return;
        }
        if (!this.placeable(m.instrument, m.levels)) return;
        for (const l of m.levels) p.book.set(l as PlacedLevel);
        p.nextPart += 1;
        if (m.lastPart) {
          s.book.clear();
          s.book.bids.push(...p.book.bids);
          s.book.asks.push(...p.book.asks);
          s.pending = null;
          s.instSeq = m.instSeq;
          s.sync = 'live';
          s.error = null;
          // The live trades start again from this snapshot: trades may have
          // been missed, so the candle history is loaded again (XM8-24).
          s.candles.restart(m.instSeq);
          for (const f of s.frames.values()) f.restart(m.instSeq);
          this.notify(`book:${m.instrument}`);
          this.notify(`trades:${m.instrument}`);
        }
        return;
      }
      case 'bookDelta': {
        if (!this.accept(m.instrument, m.instSeq)) return;
        if (!this.placeable(m.instrument, m.levels)) return;
        const s = this.entry(m.instrument);
        for (const l of m.levels) s.book.set(l as PlacedLevel);
        this.notify(`book:${m.instrument}`);
        return;
      }
      case 'trade': {
        if (!this.accept(m.instrument, m.instSeq)) return;
        const s = this.entry(m.instrument);
        if (!s.trades.some((t) => t.tradeId === m.tradeId)) {
          s.trades.unshift({
            tradeId: m.tradeId,
            eventT: m.eventT,
            price: m.price,
            qty: m.qty,
            takerSide: m.takerSide,
          });
          if (s.trades.length > TRADES_KEPT) s.trades.length = TRADES_KEPT;
          s.candles.add(m.eventT, m.price, m.qty, m.instSeq);
          for (const f of s.frames.values()) f.add(m.eventT, m.price, m.qty, m.instSeq);
        }
        this.notify(`trades:${m.instrument}`);
        return;
      }
      case 'mark':
        if (!this.acceptValue(m.instrument, m.instSeq)) return;
        {
          const s = this.entry(m.instrument);
          s.mark = m.value;
          if (m.openInterest !== undefined) s.openInterest = m.openInterest;
          // A perpetual's predicted funding rides on its mark (13.8.2): the
          // header shows it before the run's first funding event.
          if (m.predictedFunding !== undefined) {
            s.predicted = { ...m.predictedFunding, releaseT: m.releaseT };
            this.notify(`funding:${m.instrument}`);
          }
          // An open interest change repeats the last mark with its own
          // `eventT` (XM8-14): only a newer mark is a new point.
          const last = s.markSeries[s.markSeries.length - 1];
          if (last === undefined || m.eventT > last.t) {
            push(s.markSeries, { t: m.eventT, value: m.value });
          }
          if (!this.firstMarks.has(m.instrument)) {
            // The forward of that moment: the run open IV is inverted against it,
            // not against the forward of now.
            const e = this.instruments.get(m.instrument)?.expiry;
            const f = e === undefined ? null : (this.forwards.get(e)?.value ?? null);
            this.firstMarks.set(m.instrument, { t: m.eventT, value: m.value, forward: f });
          }
        }
        this.notify(`mark:${m.instrument}`);
        return;
      case 'fundingRate': {
        if (!this.acceptValue(m.instrument, m.instSeq)) return;
        const s = this.entry(m.instrument);
        s.funding = {
          eventT: m.eventT,
          rate: m.rate,
          premium: m.premium,
          interest: m.interest,
          mark: m.mark,
        };
        // A snapshot's last funding rate, seen again after a resync, is
        // no new point.
        const lastFunding = s.fundingSeries[s.fundingSeries.length - 1];
        if (lastFunding === undefined || m.eventT > lastFunding.t) {
          push(s.fundingSeries, { t: m.eventT, value: m.rate });
        }
        this.notify(`funding:${m.instrument}`);
        return;
      }
      case 'refSnapshot':
        if (this.refSync !== 'syncing') return;
        this.refSeq = m.refSeq;
        this.refSync = 'live';
        this.index = m.index;
        // A resubscription sends the same index again: no duplicate point.
        if (m.index && m.index.eventT > (this.indexSeries.at(-1)?.t ?? -1n)) {
          push(this.indexSeries, { t: m.index.eventT, value: m.index.value });
        }
        this.forwards.clear();
        for (const f of m.forwards) this.forwards.set(f.expiry, { t: f.eventT, value: f.value });
        this.notify('reference');
        return;
      case 'indexValue':
        if (!this.acceptRef(m.refSeq)) return;
        this.index = { value: m.value, stale: m.stale, eventT: m.eventT };
        push(this.indexSeries, { t: m.eventT, value: m.value });
        this.notify('reference');
        return;
      case 'optionForward':
        if (!this.acceptRef(m.refSeq)) return;
        this.forwards.set(m.expiry, { t: m.eventT, value: m.value });
        this.notify('reference');
        return;
      case 'settlement':
        if (!this.acceptRef(m.refSeq)) return;
        this.settle(m.expiry, m.price);
        return;
      case 'fixing':
        // Not shown in X-M4 (plan row 18 names index, marks and funding);
        // the counter must still advance.
        this.acceptRef(m.refSeq);
        return;
      case 'runStatus':
        this.lagNs = m.lagNs;
        this.run = {
          k: m.k,
          lagNs: m.lagNs,
          lateCount: m.lateCount,
          sealed: m.sealed,
          // An unknown phase name (a newer gateway) is no information: absent.
          ...(typeof m.phase === 'string' ? { phase: m.phase } : {}),
          ...(m.t === undefined ? {} : { t: m.t }),
          ...(m.startT === undefined ? {} : { startT: m.startT }),
          ...(m.endT === undefined ? {} : { endT: m.endT }),
          ...(m.startWall === undefined ? {} : { startWall: m.startWall }),
          ...(m.endWall === undefined ? {} : { endWall: m.endWall }),
          ...(m.previous === undefined ? {} : { previous: m.previous }),
          ...(m.verifyMismatch === undefined ? {} : { verifyMismatch: m.verifyMismatch }),
          ...(m.verifyUnverifiable === undefined
            ? {}
            : { verifyUnverifiable: m.verifyUnverifiable }),
        };
        this.notify('run');
        return;
      case 'definitionsEnd':
        if (this.listScope) this.listEnd(m.defSeq);
        return;
      case 'runEnded':
        this.endRun();
        return;
      case 'releaseEnd':
      case 'heartbeat':
      case 'welcome':
      case 'error':
      case 'subscribed':
      case 'other':
        return;
    }
  }
}

const KIND_ORDER: Record<string, number> = { Spot: 0, Future: 1, Perpetual: 2, Option: 3 };
const PUT_CALL_ORDER: Record<string, number> = { Call: 0, Put: 1, None: 2 };

function kindRank(k: Kind | Unknown): number {
  return typeof k === 'string' ? (KIND_ORDER[k] ?? 4) : 4;
}

function putCallRank(p: PutCall | Unknown): number {
  return typeof p === 'string' ? (PUT_CALL_ORDER[p] ?? 3) : 3;
}

/**
 * ECON 3.1 listing order: spot, futures by expiry, perp, options by
 * (expiry, strike, call before put); unknown kinds last. A total order:
 * every step compares a key all instruments have, and the id breaks ties.
 */
export function compareInstruments(a: Instrument, b: Instrument): number {
  const k = kindRank(a.kind) - kindRank(b.kind);
  if (k !== 0) return k;
  if (a.expiry !== b.expiry) return a.expiry < b.expiry ? -1 : 1;
  const s = compareDecimal(a.strike, b.strike);
  if (s !== 0) return s;
  const p = putCallRank(a.putCall) - putCallRank(b.putCall);
  if (p !== 0) return p;
  return a.id - b.id;
}
