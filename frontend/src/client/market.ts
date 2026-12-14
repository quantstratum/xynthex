// The market data client: one WS connection that carries market data only
// (gateway.md 13.8.1: a slow market data stream must not close an order
// session, so orders use a second connection, `OrdersClient`).
//
// It keeps the desired subscription set and replays it on every open, so
// reconnect and resync share one path (13.7), and answers the store's gap
// reports with a resubscription. A refused subscription, a run that ended
// and a protocol fault are each kept where the UI can show them. A run that
// ended does not stop the client: it reconnects to the next run.

import { type HistorySource, MarketStore, type Resync } from '../store/market';
import { decodeCandlePage } from '../wire/candles';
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

/**
 * One read of a candle history page from `GET /api/v1/candles/{id}` with
 * the bearer token (XM8-24): one-second bars, up to 2,000 per page. A 404
 * is `missing` (an instrument the REST view does not list yet); any other
 * failure, or a page of another run than `runId()`, is `retry`. The store
 * paces the retries.
 */
export function candleSource(
  token: string,
  get: CandleGet,
  runId: () => string | null = () => null,
): HistorySource {
  return async (id, to) => {
    const url = `/api/v1/candles/${String(id)}?tf=1s${to === null ? '' : `&to=${to.toString()}`}`;
    try {
      const r = await get(url, { headers: { Authorization: `Bearer ${token}` } });
      if (r.status === 404) return { kind: 'missing' };
      if (!r.ok) return { kind: 'retry' };
      const page = decodeCandlePage(await r.json(), id);
      if (page === null) return { kind: 'retry' };
      const run = runId();
      if (run !== null && page.runId !== run) return { kind: 'retry' };
      return { kind: 'page', page };
    } catch {
      return { kind: 'retry' };
    }
  };
}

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
  private nextId = 1;
  private readonly pending = new Map<number, Request>();
  private welcome: Welcome | null = null;
  private fatalReason: string | null = null;
  private refusalList: readonly Refusal[] = [];
  private readonly timers: ConnectionOptions['timers'];
  /** The run this client has seen live (its `runId`): a reconnect in it keeps the phase live. */
  private liveRun: string | null = null;
  private readonly runListeners = new Set<(runId: string) => void>();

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
    get: CandleGet = (u, init) => fetch(u, init),
  ) {
    this.timers = options.timers;
    this.store = new MarketStore((r) => {
      this.resync(r);
    });
    this.store.setHistorySource(
      candleSource(options.token, get, () => this.welcome?.runId ?? null),
      (ms) =>
        new Promise((resolve) => {
          options.timers.setTimeout(resolve, ms);
        }),
    );
    this.connection = new Connection(options, {
      onWelcome: (w) => {
        // A welcome from another run: nothing held belongs to it.
        const fresh = this.welcome !== null && this.welcome.runId !== w.runId;
        if (fresh) this.store.reset();
        this.welcome = w;
        if (fresh) for (const l of this.runListeners) l(w.runId);
        // The welcome itself is news to the views (the gate leaves on it):
        // say so now, not with whatever message comes next.
        this.store.touch('connection');
        this.replay();
      },
      onMessage: (m) => {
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
        if (s !== 'open') this.pending.clear();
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
    if (n === 0 && !this.scopes.has('all')) this.subscribe('instruments', [id]);
  }

  /**
   * One view stops watching; when none is left the instrument stays
   * subscribed among the last `KEPT_UNWATCHED`, and past that the oldest
   * leaves `live` and its data is dropped.
   */
  unwatchInstrument(id: InstrumentId): void {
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
    this.store.forget(id);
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
      this.record({ scope: 'instruments', instruments: [named] }, reason);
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
    this.record(request, reason);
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
