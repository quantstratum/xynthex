// The market data client: one WS connection that carries market data only
// (gateway.md 13.8.1: a slow market data stream must not close an order
// session, so orders use a second connection, `OrdersClient`).
//
// It keeps the desired subscription set and replays it on every open, so
// reconnect and resync share one path (13.7), and answers the store's gap
// reports with a resubscription. A refused subscription, a run that ended
// and a protocol fault are each kept where the UI can show them. A run that
// ended does not stop the client: it reconnects to the next run.
//
// Instrument ids are run-local: after a run change the old run's 45 may
// name another contract, or none (the gateway answers `UnknownInstrument`).
// So a run change drops the old ids without a word to the server, and what
// the user was watching is found again by symbol in the new run's
// definitions, then subscribed.

import { type HistorySource, MarketStore, type Resync } from '../store/market';
import { decodeCandlePage } from '../wire/candles';
import { decodeSettlements } from '../wire/settlements';
import type { InstrumentId, Scope, Welcome } from '../wire/messages';
import { Connection, type ConnectionOptions, type Handshake, isSealRefusal } from './connection';

interface Request {
  readonly scope: Scope;
  readonly instruments: readonly InstrumentId[];
}

/** A subscription the server refused. */
export interface Refusal extends Request {
  readonly reason: string;
}

/** Refusals kept for the UI. */
const REFUSALS_KEPT = 20;

/**
 * Unwatched primary instruments (selected on Trade, opened on a screen)
 * kept subscribed, with their chart, tape and stats: the most recent ones.
 */
export const KEPT_UNWATCHED = 4;

/**
 * Unwatched chain rows kept subscribed, apart from the primary ones: a
 * chain of 26 contracts left behind never pushes a primary instrument out.
 */
export const KEPT_CHAIN_UNWATCHED = 8;

/** Why a view watches an instrument: its own (`primary`) or as a chain row. */
export type WatchClass = 'primary' | 'chain';

/** A REST read: `fetch`'s shape, as much as the candle history uses. */
export type CandleGet = (
  url: string,
  init: { headers: Record<string, string> },
) => Promise<{ ok: boolean; status: number; json(): Promise<unknown> }>;

/** The server's name of a timeframe in seconds (`tf=`), or `null` for one it does not serve. */
export function tfParam(seconds: number): string | null {
  switch (seconds) {
    case 1:
      return '1s';
    case 5:
      return '5s';
    case 15:
      return '15s';
    case 60:
      return '1m';
    case 300:
      return '5m';
    case 900:
      return '15m';
    case 3_600:
      return '1h';
    case 14_400:
      return '4h';
    case 86_400:
      return '1d';
    default:
      return null;
  }
}

/**
 * One read of a candle history page from `GET /api/v1/candles/{id}` with
 * the bearer token (XM8-24): bars of the asked timeframe (one second by
 * default), up to 2,000 per page. A 404
 * is `missing` (an instrument the REST view does not list yet); any other
 * failure, or a page of another run than `runId()`, is `retry`. The store
 * paces the retries.
 */
export function candleSource(
  /** The bearer: a pasted token, or a cookie session's current one (renewed, QA 45). */
  token: string | (() => string),
  get: CandleGet,
  runId: () => string | null = () => null,
): HistorySource {
  return async (id, to, tf = 1) => {
    const name = tfParam(tf);
    if (name === null) return { kind: 'missing' };
    const url = `/api/v1/candles/${String(id)}?tf=${name}${to === null ? '' : `&to=${to.toString()}`}`;
    try {
      const bearer = typeof token === 'string' ? token : token();
      const r = await get(url, { headers: { Authorization: `Bearer ${bearer}` } });
      if (r.status === 404) return { kind: 'missing' };
      if (!r.ok) return { kind: 'retry' };
      const page = decodeCandlePage(await r.json(), id, name);
      if (page === null) return { kind: 'retry' };
      const run = runId();
      if (run !== null && page.runId !== run) return { kind: 'retry' };
      return { kind: 'page', page };
    } catch {
      return { kind: 'retry' };
    }
  };
}

/** Reads of the settlement prices per expiry, and the wait between them (ms). */
const SETTLEMENT_READS = 5;
const SETTLEMENT_WAIT_MS = 5_000;

export class MarketClient {
  readonly store: MarketStore;
  private readonly connection: Connection;
  private readonly scopes = new Set<Exclude<Scope, 'instruments'>>();
  /** Watched instruments, with how many views watch each (the chain and the selection may overlap). */
  private readonly watchers = new Map<InstrumentId, number>();
  /**
   * Instruments no view watches any more, still subscribed, oldest first:
   * going back to one shows its chart, tape and run stats so far. Past
   * `KEPT_UNWATCHED` the oldest is dropped.
   */
  private readonly lingering: InstrumentId[] = [];
  /** Instruments watched as `primary` since they were subscribed: they linger as primary. */
  private readonly primaries = new Set<InstrumentId>();
  /**
   * Watches taken in an earlier run, by id, not yet released by their
   * views: they are never sent (the id is the old run's), and a release
   * of one only counts down here.
   */
  private readonly stale = new Map<InstrumentId, number>();
  /**
   * The symbols the user watched (or kept) when the run changed, with how
   * they were watched: each is subscribed again once the new run defines it.
   */
  private readonly carry = new Map<string, WatchClass>();
  /**
   * Instruments to subscribe at the end of the definitions list or of the
   * release (one batch, not one request per definition): carried symbols
   * found again (with their class), and instruments refused
   * `UnknownInstrument` that are now defined (`null`).
   */
  private readonly ready = new Map<InstrumentId, WatchClass | null>();
  /** Refused `UnknownInstrument`: retried, once, when their definition arrives. */
  private readonly awaiting = new Set<InstrumentId>();
  /** Retried after an `UnknownInstrument` refusal in this run: a second refusal is final. */
  private readonly retried = new Set<InstrumentId>();
  /**
   * Instruments subscribed on this connection and not refused: the only
   * ones an `unsubscribe` may name. The gateway refuses one naming more
   * instruments than its view lists (`Unsupported:instruments`), which is
   * every unsubscribe while a new run lists none yet.
   */
  private readonly sentIds = new Set<InstrumentId>();
  private nextId = 1;
  private readonly pending = new Map<number, Request>();
  private welcome: Welcome | null = null;
  private fatalReason: string | null = null;
  private refusalList: readonly Refusal[] = [];
  private readonly timers: ConnectionOptions['timers'];
  private readonly bearer: () => string;
  /** The run this client has seen live (its `runId`): a reconnect in it keeps the phase live. */
  private liveRun: string | null = null;
  private readonly runListeners = new Set<(runId: string) => void>();
  /** Expiries whose settlement price is being read. */
  private readonly settling = new Set<bigint>();

  /** Called with the new `runId` when a welcome comes from another run than the last one. */
  onNewRun(listener: (runId: string) => void): () => void {
    this.runListeners.add(listener);
    return () => {
      this.runListeners.delete(listener);
    };
  }

  constructor(
    options: ConnectionOptions,
    /** How REST is read (the page's `fetch`; tests pass their own). */
    private readonly get: CandleGet = (u, init) => fetch(u, init),
  ) {
    this.bearer = () => options.tokens?.current() ?? options.token;
    this.timers = options.timers;
    this.store = new MarketStore((r) => {
      this.resync(r);
    });
    this.store.setHistorySource(
      candleSource(this.bearer, get, () => this.welcome?.runId ?? null),
      (ms) =>
        new Promise((resolve) => {
          options.timers.setTimeout(resolve, ms);
        }),
    );
    this.connection = new Connection(options, {
      onWelcome: (w) => {
        // A welcome from another run: nothing held belongs to it.
        const fresh = this.welcome !== null && this.welcome.runId !== w.runId;
        // Read the old symbols before the reset drops them.
        if (fresh) this.newRun();
        // An end seen before the first welcome was of the run that refused the hello (QA N86).
        if (fresh || (this.welcome === null && this.store.runEnded())) this.store.reset();
        this.welcome = w;
        if (fresh) for (const l of this.runListeners) l(w.runId);
        // The welcome itself is news to the views (the gate leaves on it):
        // say so now, not with whatever message comes next.
        this.store.touch('connection');
        this.replay();
      },
      onMessage: (m) => {
        if (m.type === 'instrumentDefinition') {
          this.store.apply(m);
          this.defined(m.instrument, m.symbol);
          return;
        }
        if (m.type === 'definitionsEnd' || m.type === 'releaseEnd' || m.type === 'heartbeat') {
          this.store.apply(m);
          this.flushReady();
          return;
        }
        if (m.type === 'subscribed') {
          this.pending.delete(m.id);
          // A subscribe answered after a transient refusal: the fault is over.
          this.connection.clearFault();
          return;
        }
        if (m.type === 'error' && isSealRefusal(m.reason)) {
          // The run is sealing or sealed: the market is closed (the held
          // values stay); the welcome of the next run resets the store. A
          // refused subscribe fails no instrument.
          if (m.id !== null) this.pending.delete(m.id);
          this.store.endRun();
          return;
        }
        if (m.type === 'error' && m.id !== null) {
          const request = this.pending.get(m.id);
          this.pending.delete(m.id);
          if (request) this.onRefused(request, m.reason, m.instrument);
          return;
        }
        // `runEnded` is shown by the store. The connection is kept: when the
        // server goes (a deployment starts the next run), it reconnects
        // with backoff, and the next run's welcome (another `runId`)
        // resets the store (docs/deploy.md).
        this.store.apply(m);
      },
      onState: (s) => {
        if (s !== 'open') {
          this.pending.clear();
          // A new connection knows none of them: the replay subscribes again.
          this.sentIds.clear();
        }
        this.store.setConnection(s);
      },
      onFatal: (reason) => {
        this.fatalReason = reason;
      },
      onFaultChanged: () => {
        this.store.touch('connection');
      },
      onHandshake: () => {
        this.store.touch('connection');
      },
      onRefusal: (reason) => {
        if (isSealRefusal(reason)) this.store.endRun();
      },
    });
  }

  /**
   * Reads the settlement price of a past `expiry` the stream did not give:
   * the page was opened after it (QA N158). A few tries, then it stays unknown.
   */
  readSettlement(expiry: bigint): void {
    if (this.settling.has(expiry)) return;
    this.settling.add(expiry);
    void this.settlementReads(expiry).finally(() => {
      this.settling.delete(expiry);
    });
  }

  private async settlementReads(expiry: bigint): Promise<void> {
    const run = this.welcome?.runId ?? null;
    for (let n = 0; n < SETTLEMENT_READS; n += 1) {
      if (n > 0)
        await new Promise<void>((resolve) => {
          this.timers.setTimeout(resolve, SETTLEMENT_WAIT_MS);
        });
      // Another run, or the stream gave it meanwhile.
      if ((this.welcome?.runId ?? null) !== run || this.store.settlement(expiry) !== null) return;
      try {
        const r = await this.get('/api/v1/reference', {
          headers: { Authorization: `Bearer ${this.bearer()}` },
        });
        const rows = r.ok ? decodeSettlements(await r.json()) : null;
        if ((this.welcome?.runId ?? null) !== run) return;
        const own = rows?.find((s) => s.expiry === expiry);
        if (own !== undefined) {
          this.store.settle(own.expiry, own.price);
          return;
        }
      } catch {
        // The next try, or unknown.
      }
    }
  }

  start(): void {
    this.connection.start();
  }

  stop(): void {
    this.connection.stop();
  }

  welcomeMessage(): Welcome | null {
    return this.welcome;
  }

  /** Why the server refused us, if it did (shown to the user). */
  fatal(): string | null {
    return this.fatalReason;
  }

  /** How far the current attempt's handshake got (the connecting card). */
  handshake(): Handshake {
    return this.connection.handshakeState();
  }

  /** Reconnect attempts since the last healthy connection. */
  attempts(): number {
    return this.connection.attempts();
  }

  /** The protocol the gateway's welcome named when it was not this client's. */
  mismatchProtocol(): number | null {
    return this.connection.mismatchProtocol();
  }

  /** When the pending reconnect fires (client clock, ms), or `null`. */
  nextRetryAt(): number | null {
    return this.connection.nextRetryAt();
  }

  /** True while reconnects wait for the run's seal to end (the status), not a timer. */
  sealWait(): boolean {
    return this.connection.sealWait();
  }

  /** The user's "Retry now" on the reconnect banner. */
  retryNow(): void {
    this.connection.retryNow();
  }

  /** The run phase reached live in the current run (the app calls this). */
  noteLive(): void {
    if (this.welcome !== null) this.liveRun = this.welcome.runId;
  }

  /** This run was live on this client before: a reconnect shows the banner, not the checklist. */
  liveBefore(): boolean {
    return this.welcome !== null && this.liveRun === this.welcome.runId;
  }

  /** The client's clock (ms), for the reconnect countdown. */
  now(): number {
    return this.timers.now();
  }

  /** The last protocol fault the client recovered from (shown to the user). */
  lastFault(): string | null {
    return this.connection.lastFault();
  }

  /** Subscriptions the server refused, oldest first. */
  refusals(): readonly Refusal[] {
    return this.refusalList;
  }

  /** Add a scope to the desired set and subscribe now if open; idempotent. */
  watch(scope: Exclude<Scope, 'instruments'>): void {
    if (this.scopes.has(scope)) return;
    this.scopes.add(scope);
    this.subscribe(scope);
  }

  watchInstrument(id: InstrumentId, cls: WatchClass = 'primary'): void {
    if (cls === 'primary') this.primaries.add(id);
    const n = this.watchers.get(id) ?? 0;
    this.watchers.set(id, n + 1);
    const kept = this.lingering.indexOf(id);
    if (kept >= 0) {
      // Still subscribed: its data is all there.
      this.lingering.splice(kept, 1);
      return;
    }
    // Under `all` every instrument already streams: no request of its own.
    if (n === 0 && !this.scopes.has('all')) {
      // Subscribed now: the batch at the end of the list need not name it.
      this.ready.delete(id);
      this.subscribe('instruments', [id]);
    }
  }

  /**
   * One view stops watching; when none is left the instrument stays
   * subscribed among the last `KEPT_UNWATCHED`, and past that the oldest
   * leaves `live` and its data is dropped.
   */
  unwatchInstrument(id: InstrumentId): void {
    // A watch of the previous run: its id means nothing to this run's
    // server, so it is neither kept nor unsubscribed. (A view that watched
    // the same number in both runs releases the old watch first; the
    // counts agree once both are released.)
    const old = this.stale.get(id);
    if (old !== undefined) {
      if (old > 1) this.stale.set(id, old - 1);
      else this.stale.delete(id);
      return;
    }
    const n = this.watchers.get(id) ?? 0;
    if (n === 0) return;
    if (n > 1) {
      this.watchers.set(id, n - 1);
      return;
    }
    this.watchers.delete(id);
    if (this.scopes.has('all')) return;
    this.lingering.push(id);
    this.trim();
  }

  /**
   * Drop the oldest lingering chain rows, then primaries, each past its
   * own bound. Held instruments (positions, open orders) are watched by
   * the app while held, so they never linger while held; once closed or
   * cancelled they linger as primary.
   */
  private trim(): void {
    for (const [primary, bound] of [
      [false, KEPT_CHAIN_UNWATCHED],
      [true, KEPT_UNWATCHED],
    ] as const) {
      const ones = this.lingering.filter((i) => this.primaries.has(i) === primary);
      for (const old of ones.slice(0, Math.max(0, ones.length - bound))) {
        this.lingering.splice(this.lingering.indexOf(old), 1);
        this.drop(old);
      }
    }
  }

  private drop(id: InstrumentId): void {
    this.primaries.delete(id);
    this.ready.delete(id);
    this.awaiting.delete(id);
    this.store.forget(id);
    // Only an instrument this connection subscribed: one never sent (still
    // waiting for its definition) or refused is unknown to the server.
    if (!this.sentIds.delete(id)) return;
    this.connection.send({
      type: 'unsubscribe',
      id: this.nextId++,
      scope: 'instruments',
      instruments: [id],
    });
  }

  /**
   * A refused subscription. A batch (the replay after a reconnect) is not
   * failed whole for one bad id: the instrument the server names is
   * failed and the rest retried as a batch; with none named, each is
   * retried on its own, so only the bad ones end in `error`.
   */
  private onRefused(request: Request, reason: string, named: number | null): void {
    const batch = request.scope === 'instruments' && request.instruments.length > 1;
    if (batch && named !== null && request.instruments.includes(named)) {
      this.refuse(named, reason);
      this.subscribe(
        'instruments',
        request.instruments.filter((i) => i !== named),
      );
      return;
    }
    if (batch) {
      for (const i of request.instruments) this.subscribe('instruments', [i]);
      return;
    }
    const [only] = request.instruments;
    if (request.scope === 'instruments' && only !== undefined) {
      this.refuse(only, reason);
      return;
    }
    this.record(request, reason);
  }

  /**
   * One instrument refused, shown as such. `UnknownInstrument` may only
   * mean the run has not listed it yet (a link, or a subscription sent
   * before a new run's listing): it is retried, once, when its definition
   * arrives, so its book and chain cells do not stay in error. Any other
   * reason, or a second refusal, is final.
   */
  private refuse(id: InstrumentId, reason: string): void {
    this.sentIds.delete(id);
    if (reason === 'UnknownInstrument' && !this.retried.has(id)) {
      if (this.store.instrument(id) !== undefined) {
        // Defined already (it arrived while the refusal was on its way).
        this.retried.add(id);
        this.subscribe('instruments', [id]);
        return;
      }
      this.awaiting.add(id);
    }
    this.record({ scope: 'instruments', instruments: [id] }, reason);
  }

  /**
   * A run change (a welcome with another `runId`), before the store drops
   * the old run. The old ids are released here, never sent again nor
   * unsubscribed (the server has no such subscription and may not know the
   * id); what was watched or kept is remembered by symbol.
   */
  private newRun(): void {
    this.carry.clear();
    // Under `all` every instrument streams anyway: nothing to carry.
    if (!this.scopes.has('all')) {
      for (const id of [...this.watchers.keys(), ...this.lingering]) {
        const symbol = this.store.instrument(id)?.symbol;
        if (symbol === undefined) continue;
        const cls = this.primaries.has(id) ? 'primary' : 'chain';
        if (this.carry.get(symbol) !== 'primary') this.carry.set(symbol, cls);
      }
    }
    for (const [id, n] of this.watchers) this.stale.set(id, (this.stale.get(id) ?? 0) + n);
    this.watchers.clear();
    this.lingering.length = 0;
    this.primaries.clear();
    this.ready.clear();
    this.awaiting.clear();
    this.retried.clear();
    this.sentIds.clear();
  }

  /** A definition arrived (and is in the store): a carried symbol or a refused id may now be subscribed. */
  private defined(id: InstrumentId, symbol: string): void {
    const cls = this.carry.get(symbol);
    if (cls !== undefined) {
      this.carry.delete(symbol);
      this.ready.set(id, cls);
    }
    if (this.awaiting.delete(id)) {
      this.retried.add(id);
      if (!this.ready.has(id)) this.ready.set(id, null);
    }
  }

  /**
   * Subscribe what became ready, in one request. A carried instrument no
   * view watches yet is kept (lingering) until the views, which find it by
   * symbol too, watch it again; the carried set is what the previous run
   * held, so this never holds more than that run did. A refused one is
   * sent only if still watched or kept.
   */
  private flushReady(): void {
    if (this.ready.size === 0) return;
    const ids: InstrumentId[] = [];
    for (const [id, cls] of this.ready) {
      const held = this.watchers.has(id) || this.lingering.includes(id);
      if (cls === null) {
        if (held) ids.push(id);
        continue;
      }
      // A view got there first: already subscribed.
      if (held) continue;
      if (cls === 'primary') this.primaries.add(id);
      this.lingering.push(id);
      ids.push(id);
    }
    this.ready.clear();
    if (ids.length > 0 && !this.scopes.has('all')) this.subscribe('instruments', ids);
  }

  private record(request: Request, reason: string): void {
    this.refusalList = [...this.refusalList, { ...request, reason }].slice(-REFUSALS_KEPT);
    this.store.rejected(request.scope, request.instruments, reason);
  }

  private subscribe(scope: Scope, instruments: readonly InstrumentId[] = []): void {
    const id = this.nextId++;
    const sent = this.connection.send(
      scope === 'instruments'
        ? { type: 'subscribe', id, scope, instruments }
        : { type: 'subscribe', id, scope },
    );
    if (sent) {
      for (const i of instruments) this.sentIds.add(i);
      this.pending.set(id, { scope, instruments });
      this.store.subscribed(scope, instruments);
    }
  }

  private replay(): void {
    for (const scope of this.scopes) this.subscribe(scope);
    const ids = [...this.watchers.keys(), ...this.lingering];
    if (ids.length > 0) this.subscribe('instruments', ids);
  }

  private resync(r: Resync): void {
    if (r.scope !== 'instruments') {
      this.subscribe(r.scope);
      return;
    }
    // Only what the client still watches.
    const ids = (r.instruments ?? []).filter(
      (i) => this.watchers.has(i) || this.lingering.includes(i) || this.scopes.has('all'),
    );
    if (ids.length > 0) this.subscribe('instruments', ids);
  }
}
