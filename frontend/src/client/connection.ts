// One authenticated WS connection (gateway.md 13.8.1): hello first, the
// token never in the URL (ADR 0015 decision 11), reconnect with
// exponential backoff, equal jitter and a cap that never stops silently,
// and staleness at three of the server's declared heartbeat intervals
// (13.7).
//
// Nothing fails silently: the last protocol fault (an undecodable frame, a
// stale stream, a missing welcome) is kept for the UI, and the backoff
// resets only after a connection stayed healthy, so a server that
// welcomes and then breaks at once is not hammered.

import { decodeServer, DecodeError, encodeClient } from '../wire/decode';
import {
  PROTOCOL_VERSION,
  type ClientMessage,
  type ServerMessage,
  type Welcome,
} from '../wire/messages';
import type { TokenProvider, TokenRenewal } from './gatewayToken';
import { nextPollDelay, type StatusRead } from './status';
import type { Socket, SocketFactory, Timers } from './transport';

export type ConnectionState = 'disconnected' | 'connecting' | 'open';

export interface ConnectionOptions {
  readonly url: string;
  /** The token of the first hello (a pasted one is the only one). */
  readonly token: string;
  /**
   * A cookie session's renewable token (QA 45): each hello sends its
   * current token, a reconnect first asks it for one with life left, and
   * a `NotAuthorized` before the welcome renews it once and retries.
   * Without it the token is `token`, and `NotAuthorized` is final.
   */
  readonly tokens?: TokenProvider;
  readonly socket: SocketFactory;
  readonly timers: Timers;
  readonly backoffBaseMs?: number;
  readonly backoffCapMs?: number;
  /** How long an open socket may wait for the welcome (default 10 s). */
  readonly welcomeTimeoutMs?: number;
  /** How long a welcomed connection must last to reset the backoff (default 10 s). */
  readonly healthyMs?: number;
  /**
   * The public status, read while the run seals: after a seal refusal the
   * client waits for `starting` or `live` here instead of reconnecting with
   * backoff. Without it a seal waits `sealCapMs` between attempts.
   */
  readonly readStatus?: () => Promise<StatusRead>;
  /** The base status poll during a seal (default 2 s, growing as `usePublicStatus`). */
  readonly sealPollMs?: number;
  /** The longest wait between attempts during a seal, whatever the status says (default 60 s). */
  readonly sealCapMs?: number;
}

export interface ConnectionEvents {
  /** The welcome arrived: the connection is usable. */
  onWelcome(welcome: Welcome): void;
  onMessage(message: ServerMessage): void;
  onState(state: ConnectionState): void;
  /** A final refusal the user must see: the token or the protocol (`FINAL_REFUSALS`). */
  onFatal(reason: string): void;
  /** The handshake advanced (socket open, hello sent). */
  onHandshake?(step: Handshake): void;
  /** The kept fault changed (set, or cleared after a healthy period). */
  onFaultChanged?(fault: string | null): void;
  /** A transient refusal before the welcome (the reason; a reconnect follows). */
  onRefusal?(reason: string): void;
}

const STALE_INTERVALS = 3;

/**
 * Refusals before the welcome that are final: the token (`NotAuthorized`)
 * or the protocol (`Unsupported`). Any other reason (`SessionLimit` while
 * the old session is still held at a run restart, a full feed, an edge
 * that is not ready) is transient: kept as the fault, then a reconnect with
 * backoff.
 */
export const FINAL_REFUSALS: ReadonlySet<string> = new Set(['NotAuthorized', 'Unsupported']);

/**
 * The fatal reason when a cookie session's token could not be renewed
 * because `/auth/me` says the session is gone: the user signs in again.
 */
export const SESSION_GONE = 'SessionGone';

/**
 * A refusal that means the run no longer takes clients (gateway.md 13.8.2):
 * `RunEnded:sealing` while its files are written, `RunEnded` after. A
 * connection or a subscribe gets it; the client shows the run as sealing
 * and waits for the public status to say `starting` or `live` (at most
 * `sealCapMs` between attempts), not the backoff. Anything else
 * (`IngressFull:hub`, the hub's backpressure) is transient and changes no
 * phase.
 */
export const isSealRefusal = (reason: string): boolean =>
  reason === 'RunEnded' || reason.startsWith('RunEnded:');

/** The reason the gateway gave in a fault, or `null` for a fault of the connection itself. */
export const gatewayReason = (fault: string): string | null =>
  /^(?:server error|refused before welcome): (.*)$/s.exec(fault)?.[1] ?? null;

/** A stream's last fault is only that the run ended, which the page says already. */
export const isRunEndFault = (fault: string): boolean => isSealRefusal(gatewayReason(fault) ?? '');

/** How far the handshake of the current attempt got (the connecting card's steps). */
export type Handshake = 'idle' | 'socket' | 'hello' | 'welcomed';
/** Faults that only a healthy period clears (not an answered request). */
const PERSISTENT_FAULT = /^(undecodable frame|stale)\b/;
/** A fault that would come back after every reconnect (kept until healthy). */
export function persistentFault(fault: string | null): boolean {
  return fault !== null && PERSISTENT_FAULT.test(fault);
}
/** The longest fault text kept for the UI. */
export const FAULT_MAX = 200;

type TimerName = 'retry' | 'staleTimer' | 'welcomeTimer' | 'healthyTimer' | 'sealPoll';

export class Connection {
  private socket: Socket | null = null;
  private state: ConnectionState = 'disconnected';
  private attempt = 0;
  private retry: unknown = null;
  private staleTimer: unknown = null;
  private welcomeTimer: unknown = null;
  private healthyTimer: unknown = null;
  private sealPoll: unknown = null;
  /**
   * The run refused this client as sealing or ended: attempts wait for the
   * public status to say `starting` or `live` (or the cap), not the backoff.
   */
  private sealed = false;
  /** Bumped by each seal wait and by `clearTimers`: a status read of an older one is dropped. */
  private sealEpoch = 0;
  private sealPollMs: number | null = null;
  private heartbeatMs = 0;
  private stopped = false;
  private welcomed = false;
  /** The protocol of a welcome this client does not speak, for the mismatch card. */
  private welcomeProtocol: number | null = null;
  private fault: string | null = null;
  private handshake: Handshake = 'idle';
  /** When the pending reconnect fires, on the client's clock; `null` when none is pending. */
  private retryAt: number | null = null;
  /** The token the current attempt's hello sent. */
  private sentToken: string;
  /** The renewal a `NotAuthorized` started: the next attempt waits for it. */
  private pendingRenewal: Promise<TokenRenewal> | null = null;
  /** A refused token was renewed since the last welcome: a second refusal is final. */
  private renewed = false;
  /** Bumped by `clearTimers`: a token answer for an older attempt opens nothing. */
  private tokenEpoch = 0;

  constructor(
    private readonly options: ConnectionOptions,
    private readonly events: ConnectionEvents,
  ) {
    this.sentToken = options.token;
  }

  connectionState(): ConnectionState {
    return this.state;
  }

  /** How far the current attempt's handshake got. */
  handshakeState(): Handshake {
    return this.handshake;
  }

  /** Reconnect attempts since the last healthy connection. */
  attempts(): number {
    return this.attempt;
  }

  /** The protocol a refused welcome named (a mismatch), or `null`. */
  mismatchProtocol(): number | null {
    return this.welcomeProtocol;
  }

  /** When the pending reconnect fires (client clock, ms), or `null`. */
  nextRetryAt(): number | null {
    return this.retryAt;
  }

  /**
   * The user's "Retry now": the pending reconnect fires at once. With an
   * attempt in flight there is nothing to fire yet: the next failure then
   * retries at once instead of after a backoff.
   */
  retryNow(): void {
    if (this.stopped) return;
    if (this.retry === null) {
      this.soon = true;
      return;
    }
    this.clearTimer('retry');
    this.retryAt = null;
    this.reconnect();
  }

  /**
   * Drop this socket and connect again at once: the server forgets what
   * the old socket held (a logon it still counts). Not a stop.
   */
  reset(): void {
    if (this.stopped) return;
    const s = this.socket;
    this.socket = null;
    s?.close();
    this.soon = true;
    this.lost();
  }

  /**
   * A request was answered in this connection: a kept refusal is over. A
   * frame that could not be decoded, or a stale stream, is not: it may
   * come again after every welcome, so it stays until a healthy period.
   */
  clearFault(): void {
    if (this.fault === null || PERSISTENT_FAULT.test(this.fault)) return;
    this.fault = null;
    this.events.onFaultChanged?.(null);
  }

  /** The last protocol fault, kept for the UI until a healthy period passes. */
  lastFault(): string | null {
    return this.fault;
  }

  start(): void {
    this.stopped = false;
    this.open();
  }

  /** A deliberate stop: no reconnect until `start` again. */
  stop(): void {
    this.stopped = true;
    this.pendingRenewal = null;
    this.clearTimers();
    const s = this.socket;
    this.socket = null;
    s?.close();
    this.setState('disconnected');
  }

  send(message: ClientMessage): boolean {
    if (!this.socket || !this.welcomed) return false;
    this.socket.send(encodeClient(message));
    return true;
  }

  /** Send an already encoded frame (the order entry messages, `wire/orders.ts`). */
  sendText(text: string): boolean {
    if (!this.socket || !this.welcomed) return false;
    this.socket.send(text);
    return true;
  }

  /** A frame the caller could not decode: kept as a fault, then a reconnect. */
  protocolFault(fault: string): void {
    this.faulted(fault);
  }

  /**
   * The delay before reconnect attempt `n` (from 0): equal jitter under a
   * cap, between half the ceiling and all of it, so a retry is never at
   * once and the growth shows even when the draws are low.
   */
  backoffMs(n: number): number {
    const base = this.options.backoffBaseMs ?? 1_000;
    const cap = this.options.backoffCapMs ?? 30_000;
    const ceiling = Math.min(cap, base * 2 ** Math.min(n, 30));
    return Math.floor(ceiling / 2 + (this.options.timers.random() * ceiling) / 2);
  }

  private setState(s: ConnectionState): void {
    if (s === this.state) return;
    this.state = s;
    this.events.onState(s);
  }

  private open(): void {
    this.welcomed = false;
    this.handshake = 'idle';
    this.setState('connecting');
    const socket = this.options.socket(this.options.url);
    this.socket = socket;
    socket.onopen = () => {
      if (socket !== this.socket) return;
      this.handshake = 'socket';
      // Read at hello: a token renewed while the last socket was open is used now.
      const token = this.options.tokens?.current() ?? this.options.token;
      this.sentToken = token;
      socket.send(encodeClient({ type: 'hello', protocol: PROTOCOL_VERSION, token }));
      this.handshake = 'hello';
      this.events.onHandshake?.('hello');
      this.welcomeTimer = this.options.timers.setTimeout(() => {
        this.welcomeTimer = null;
        this.faulted('no welcome');
      }, this.options.welcomeTimeoutMs ?? 10_000);
    };
    socket.onmessage = (text) => {
      if (socket !== this.socket) return;
      this.received(text);
    };
    socket.onclose = () => {
      if (socket !== this.socket) return;
      this.lost();
    };
  }

  private received(text: string): void {
    let message: ServerMessage;
    try {
      message = decodeServer(text);
    } catch (e) {
      // A frame we cannot decode: drop the connection and resync on reconnect.
      if (e instanceof DecodeError) {
        this.faulted(`undecodable frame: ${e.message}`);
        return;
      }
      throw e;
    }
    this.armStale();
    if (!this.welcomed) {
      if (message.type === 'welcome') {
        if (message.protocol !== PROTOCOL_VERSION) {
          this.welcomeProtocol = message.protocol;
          this.fatal('Unsupported');
          return;
        }
        this.welcomed = true;
        this.renewed = false;
        this.soon = false;
        this.handshake = 'welcomed';
        this.clearTimer('welcomeTimer');
        this.heartbeatMs = message.heartbeatMs;
        this.sealed = false;
        this.armStale();
        this.healthyTimer = this.options.timers.setTimeout(() => {
          this.healthyTimer = null;
          this.attempt = 0;
          if (this.fault !== null) {
            this.fault = null;
            this.events.onFaultChanged?.(null);
          }
        }, this.options.healthyMs ?? 10_000);
        this.setState('open');
        this.events.onWelcome(message);
        return;
      }
      if (message.type === 'error') {
        const tokens = this.options.tokens;
        if (message.reason === 'NotAuthorized' && tokens !== undefined && !this.renewed) {
          // A cookie session's token expired (a run change outlived it) or
          // was revoked: renew it once and retry at once, silently.
          this.renewed = true;
          this.pendingRenewal = tokens.renew(this.sentToken);
          const s = this.socket;
          this.socket = null;
          s?.close();
          this.soon = true;
          this.lost();
          return;
        }
        if (FINAL_REFUSALS.has(message.reason)) this.fatal(message.reason);
        else {
          // Each refusal decides: a seal waits for the status, any other
          // reason backs off, even after a seal.
          this.sealed = isSealRefusal(message.reason);
          this.events.onRefusal?.(message.reason);
          this.faulted(`refused before welcome: ${message.reason}`);
        }
        return;
      }
      return;
    }
    if (message.type === 'error' && message.id === null) {
      // An error after the welcome that answers no request: keep its reason
      // for the UI; the server closes and the client reconnects.
      this.sealed = isSealRefusal(message.reason);
      this.fault = `server error: ${message.reason.slice(0, FAULT_MAX)}`;
      this.events.onFaultChanged?.(this.fault);
    }
    this.events.onMessage(message);
  }

  private fatal(reason: string): void {
    // The reason first, so a view that re-renders on the state change sees it.
    this.events.onFatal(reason);
    this.stop();
  }

  /** A fault the client recovers from: keep it, close, reconnect. */
  private faulted(fault: string): void {
    // Server text is unbounded: keep a short prefix.
    this.fault = fault.length > FAULT_MAX ? `${fault.slice(0, FAULT_MAX)}…` : fault;
    this.events.onFaultChanged?.(this.fault);
    this.socket?.close();
    this.lost();
  }

  private armStale(): void {
    this.clearTimer('staleTimer');
    if (this.heartbeatMs <= 0) return;
    this.staleTimer = this.options.timers.setTimeout(() => {
      this.staleTimer = null;
      this.faulted(`stale: no message for ${STALE_INTERVALS} heartbeat intervals`);
    }, STALE_INTERVALS * this.heartbeatMs);
  }

  private clearTimer(name: TimerName): void {
    const handle = this[name];
    if (handle !== null) this.options.timers.clearTimeout(handle);
    this[name] = null;
  }

  /** A reconnect was asked for while an attempt was in flight. */
  private soon = false;

  private clearTimers(): void {
    this.sealEpoch += 1;
    this.tokenEpoch += 1;
    this.retryAt = null;
    this.clearTimer('retry');
    this.clearTimer('staleTimer');
    this.clearTimer('welcomeTimer');
    this.clearTimer('healthyTimer');
    this.clearTimer('sealPoll');
  }

  private lost(): void {
    this.socket = null;
    this.welcomed = false;
    this.clearTimers();
    this.setState('disconnected');
    if (this.stopped) return;
    if (this.sealed && !this.soon) {
      this.waitSeal();
      return;
    }
    const delay = this.soon ? 0 : this.backoffMs(this.attempt);
    this.soon = false;
    this.attempt += 1;
    this.retryAt = this.options.timers.now() + delay;
    this.retry = this.options.timers.setTimeout(() => {
      this.retry = null;
      this.retryAt = null;
      if (!this.stopped) this.reconnect();
    }, delay);
  }

  /**
   * A reconnect: with a cookie session's tokens, first a token with life
   * left (or the renewal a refusal started), then the socket. A session
   * found gone is final (`SESSION_GONE`); a renewal that failed for
   * another reason is a fault, retried with backoff.
   */
  private reconnect(): void {
    const tokens = this.options.tokens;
    if (tokens === undefined) {
      this.open();
      return;
    }
    const pending = this.pendingRenewal ?? tokens.forReconnect();
    this.pendingRenewal = null;
    const epoch = this.tokenEpoch;
    this.handshake = 'idle';
    this.setState('connecting');
    void pending.then((r) => {
      if (epoch !== this.tokenEpoch || this.stopped) return;
      if (r.kind === 'token') this.open();
      else if (r.kind === 'gone') this.fatal(SESSION_GONE);
      else this.faulted('gateway token not renewed');
    });
  }

  /** True while attempts wait for the run's seal to end. */
  sealWait(): boolean {
    return this.sealed;
  }

  /**
   * During a seal: no backoff (every attempt would be refused). The status
   * is polled as `usePublicStatus` does, and an attempt is made when it says
   * `starting` or `live`; at most `sealCapMs` passes between attempts.
   */
  private waitSeal(): void {
    this.attempt += 1;
    const epoch = ++this.sealEpoch;
    const cap = this.options.sealCapMs ?? 60_000;
    this.retryAt = this.options.timers.now() + cap;
    this.retry = this.options.timers.setTimeout(() => {
      this.retry = null;
      this.retryAt = null;
      this.clearTimer('sealPoll');
      if (!this.stopped) this.reconnect();
    }, cap);
    const read = this.options.readStatus;
    if (read === undefined) return;
    const base = this.options.sealPollMs ?? 2_000;
    this.sealPollMs = null;
    const poll = (delay: number) => {
      this.sealPoll = this.options.timers.setTimeout(() => {
        this.sealPoll = null;
        if (epoch !== this.sealEpoch || this.stopped) return;
        void read()
          .catch((): StatusRead => ({ kind: 'retry' }))
          .then((r) => {
            // Moved on meanwhile: an attempt was made, or the client stopped.
            if (epoch !== this.sealEpoch || this.retry === null || this.stopped) return;
            if (r.kind === 'ok' && (r.status.phase === 'starting' || r.status.phase === 'live')) {
              this.clearTimer('retry');
              this.retryAt = null;
              // The seal is over: a refusal of this attempt for another
              // reason backs off as usual.
              this.sealed = false;
              // The first refusal of the new run starts the backoff afresh.
              this.attempt = 0;
              this.reconnect();
              return;
            }
            const next = nextPollDelay(this.sealPollMs, r, base);
            this.sealPollMs = next;
            // A status that cannot be read: the cap alone.
            if (next !== null) poll(next);
          });
      }, delay);
    };
    poll(base);
  }
}
