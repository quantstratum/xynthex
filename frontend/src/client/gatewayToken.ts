// The short-lived gateway token of a cookie session (a temporary account
// or Google): `POST /auth/gateway-token` mints one that lives 15 minutes,
// and a run lasts 20, so the token the tab connected with is too old for
// the reconnect a run change makes (QA 45). This source renews it before
// it expires (at about 80% of its life, with jitter, and when the tab shows
// again), on a reconnect that finds it old, and once after the gateway
// refuses it; only when `/auth/me` says the cookie session is gone does
// the user have to sign in again.
//
// The gateway reads the token at hello only: a token renewed while a
// socket is open changes nothing on that socket (no reconnect, so no
// order session closes and cancel on disconnect is not triggered); it is
// what the next hello sends. A pasted account token has no source and
// keeps its old behaviour.

import type { Timers } from './transport';

/** What a renewal gave. */
export type TokenRenewal =
  /** A token to send in the next hello. */
  | { readonly kind: 'token'; readonly token: string }
  /** `/auth/me` says the cookie session is gone: the user signs in again. */
  | { readonly kind: 'gone' }
  /** The renewal failed for another reason (network, rate limit): later. */
  | { readonly kind: 'retry' };

/** The token a connection sends in its hello, and how it gets a new one. */
export interface TokenProvider {
  /** The token for the next hello. */
  current(): string;
  /** Before a reconnect: the kept token while it has life left, else a new one. */
  forReconnect(): Promise<TokenRenewal>;
  /** The gateway refused `refused` (`NotAuthorized`): a new token, unless another stream already got one. */
  renew(refused: string): Promise<TokenRenewal>;
}

/** A minted token: `expiresAt` in Unix seconds, as `POST /auth/gateway-token` answers. */
export interface MintedToken {
  readonly token: string;
  readonly expiresAt: number;
}

/** Whether the cookie session still stands (`GET /auth/me`). */
export type SessionCheck = 'active' | 'gone' | 'unknown';

export interface SessionTokenDeps {
  readonly mint: () => Promise<MintedToken>;
  readonly session: () => Promise<SessionCheck>;
  /** `now` is the wall clock (ms): a page asleep for minutes must see the time pass. */
  readonly timers: Timers;
}

/** The share of a token's life after which it is renewed. */
export const RENEW_AT = 0.8;
/** At most this share earlier, at random, so tabs do not renew together. */
export const RENEW_JITTER = 0.05;
/** The life assumed when `expiresAt` makes no sense on this clock (the server's TTL). */
export const DEFAULT_TTL_MS = 15 * 60_000;
/** After a renewal that failed for a transient reason, the next try. */
export const RENEW_RETRY_MS = 30_000;
const MIN_TTL_MS = 30_000;
const MAX_TTL_MS = 24 * 60 * 60_000;

export class SessionTokens implements TokenProvider {
  private token = '';
  /** When the token should be renewed, on `timers.now()`; 0 when it is known refused. */
  private renewAt = 0;
  private inflight: Promise<TokenRenewal> | null = null;
  private timer: unknown = null;
  private stopped = false;
  private ended = false;
  private readonly goneListeners = new Set<() => void>();

  constructor(
    initial: MintedToken,
    private readonly deps: SessionTokenDeps,
  ) {
    this.take(initial);
  }

  current(): string {
    return this.token;
  }

  /** When the kept token is due for renewal (`timers.now()` ms). */
  renewDueAt(): number {
    return this.renewAt;
  }

  /** `/auth/me` said the cookie session is gone. */
  gone(): boolean {
    return this.ended;
  }

  /** Called once when the cookie session is found gone. */
  onGone(listener: () => void): () => void {
    this.goneListeners.add(listener);
    return () => {
      this.goneListeners.delete(listener);
    };
  }

  forReconnect(): Promise<TokenRenewal> {
    if (this.inflight !== null) return this.inflight;
    if (this.ended) return Promise.resolve({ kind: 'gone' });
    if (this.deps.timers.now() < this.renewAt) {
      return Promise.resolve({ kind: 'token', token: this.token });
    }
    return this.mint();
  }

  renew(refused: string): Promise<TokenRenewal> {
    if (this.inflight !== null) return this.inflight;
    if (this.ended) return Promise.resolve({ kind: 'gone' });
    // The other stream was refused first and already renewed it.
    if (refused !== this.token) return Promise.resolve({ kind: 'token', token: this.token });
    // Known refused: a failed renewal leaves the next reconnect minting.
    this.renewAt = 0;
    return this.mint();
  }

  /** The tab shows again: background timers may have been throttled, so renew a due token now. */
  visible(): void {
    if (this.stopped || this.ended || this.inflight !== null) return;
    if (this.deps.timers.now() >= this.renewAt) void this.mint();
  }

  /** The user left: no more renewals. */
  stop(): void {
    this.stopped = true;
    this.clearTimer();
  }

  private take(m: MintedToken): void {
    const now = this.deps.timers.now();
    const left = m.expiresAt * 1000 - now;
    // A client clock far from the server's: assume the server's TTL.
    const ttl =
      Number.isFinite(left) && left >= MIN_TTL_MS && left <= MAX_TTL_MS ? left : DEFAULT_TTL_MS;
    this.token = m.token;
    this.renewAt = now + ttl * (RENEW_AT - RENEW_JITTER * this.deps.timers.random());
    this.schedule(this.renewAt - now);
  }

  private schedule(ms: number): void {
    this.clearTimer();
    if (this.stopped || this.ended) return;
    this.timer = this.deps.timers.setTimeout(
      () => {
        this.timer = null;
        void this.mint();
      },
      Math.max(0, ms),
    );
  }

  private clearTimer(): void {
    if (this.timer === null) return;
    this.deps.timers.clearTimeout(this.timer);
    this.timer = null;
  }

  private mint(): Promise<TokenRenewal> {
    if (this.inflight !== null) return this.inflight;
    const run = async (): Promise<TokenRenewal> => {
      // Never settle in the same tick: `inflight` is set before this ends.
      await Promise.resolve();
      try {
        const m = await this.deps.mint();
        if (!this.stopped) this.take(m);
        return { kind: 'token', token: m.token };
      } catch {
        let check: SessionCheck;
        try {
          check = await this.deps.session();
        } catch {
          check = 'unknown';
        }
        if (check === 'gone') {
          this.markGone();
          return { kind: 'gone' };
        }
        this.schedule(RENEW_RETRY_MS);
        return { kind: 'retry' };
      } finally {
        this.inflight = null;
      }
    };
    const p = run();
    this.inflight = p;
    return p;
  }

  private markGone(): void {
    if (this.ended) return;
    this.ended = true;
    this.clearTimer();
    for (const l of this.goneListeners) l();
  }
}
