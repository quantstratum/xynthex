// The gateway's public run status (`GET /api/v1/status`, XM8-BE1): no
// token, no account, no feed. The client polls it only while the market
// stream is down or the run has ended, to show the next run starting.

import { DecodeError, decodeServer } from '../wire/decode';
import { noteServerDate } from './serverClock';
import type { PublishedDecimal } from '../units';
import type { Phase, PreviousRun } from '../wire/messages';

export interface PublicStatus {
  readonly phase: Phase | null;
  readonly runId: string | null;
  readonly sealed: boolean;
  /** The run's speed, when the gateway gave one. */
  readonly k?: PublishedDecimal;
  readonly t?: bigint;
  readonly startT?: bigint;
  readonly endT?: bigint;
  readonly startWall?: bigint;
  readonly endWall?: bigint;
  /** The run before this one and its verification (XM8-21). */
  readonly previous?: PreviousRun;
  /** The run directories whose verification failed. */
  readonly verifyMismatch?: number;
  /** The run directories that could not be verified. */
  readonly verifyUnverifiable?: number;
  /** What the run waits for before it starts: `verification` (the backlog cap). */
  readonly waitingFor?: string;
  /** While it waits: the run whose verification it waits for. */
  readonly waitingOn?: string;
}

const TIMES = ['phase', 't', 'startT', 'endT', 'startWall', 'endWall', 'previous'] as const;

/**
 * The status answer, or `null` when it is not one (a refusal, an older
 * gateway). Its fields are those of `runStatus`, so the WS decoder reads
 * them: one decoder for both (gateway.md 13.8.2).
 */
export function decodeStatus(body: unknown): PublicStatus | null {
  if (typeof body !== 'object' || body === null) return null;
  const o = body as Readonly<Record<string, unknown>>;
  const frame: Record<string, unknown> = {
    type: 'runStatus',
    k: o.k ?? '0',
    lagNs: '0',
    lateCount: '0',
    sealed: o.sealed ?? false,
  };
  // Absent when unknown (gateway.md 13.8.2); a null is read as absent too.
  for (const key of TIMES) if (o[key] !== undefined && o[key] !== null) frame[key] = o[key];
  try {
    const m = decodeServer(JSON.stringify(frame));
    if (m.type !== 'runStatus') return null;
    return {
      // An unknown phase name says nothing: read as no phase.
      phase: typeof m.phase === 'string' ? m.phase : null,
      runId: typeof o.runId === 'string' ? o.runId : null,
      sealed: m.sealed,
      ...(o.k === undefined || o.k === null ? {} : { k: m.k }),
      ...(m.t === undefined ? {} : { t: m.t }),
      ...(m.startT === undefined ? {} : { startT: m.startT }),
      ...(m.endT === undefined ? {} : { endT: m.endT }),
      ...(m.startWall === undefined ? {} : { startWall: m.startWall }),
      ...(m.endWall === undefined ? {} : { endWall: m.endWall }),
      ...(m.previous === undefined ? {} : { previous: m.previous }),
      ...(typeof o.verifyMismatch === 'number' ? { verifyMismatch: o.verifyMismatch } : {}),
      ...(typeof o.verifyUnverifiable === 'number'
        ? { verifyUnverifiable: o.verifyUnverifiable }
        : {}),
      ...(typeof o.waitingFor === 'string' ? { waitingFor: o.waitingFor } : {}),
      ...(typeof o.waitingOn === 'string' ? { waitingOn: o.waitingOn } : {}),
    };
  } catch (e) {
    if (e instanceof DecodeError) return null;
    throw e;
  }
}

/** How a read of the status went: an answer, a failure worth retrying, or a refusal that will not change. */
export type StatusRead =
  | { readonly kind: 'ok'; readonly status: PublicStatus }
  | { readonly kind: 'retry' }
  | { readonly kind: 'fatal' };

type Get = (
  url: string,
  init: { signal: AbortSignal },
) => Promise<{
  ok: boolean;
  status: number;
  json: () => Promise<unknown>;
  headers?: { get: (name: string) => string | null };
}>;

/** The read gives up after this long (the proxy's own timeout is far longer). */
export const STATUS_TIMEOUT_MS = 5_000;

/**
 * One read of the public status from this page's origin. A 4xx answer is
 * fatal (no such endpoint on this gateway, or refused): polling stops.
 * Anything else that is not a status is retried.
 */
/** The HTTP statuses that end the polling: no such endpoint, or not allowed. */
const FATAL_STATUS: ReadonlySet<number> = new Set([401, 403, 404]);

export async function readStatus(
  get: Get = (u, init) => fetch(u, init),
  timeoutMs = STATUS_TIMEOUT_MS,
  apiOrigin = '',
): Promise<StatusRead> {
  const abort = new AbortController();
  const timer = setTimeout(() => {
    abort.abort();
  }, timeoutMs);
  const base = apiOrigin.replace(/\/+$/, '');
  try {
    const sent = Date.now();
    const r = await get(`${base}/api/v1/status`, { signal: abort.signal });
    noteServerDate(r.headers?.get('date'), sent);
    // Only "no such endpoint" or "not allowed" is final; 408, 429 and the
    // rest are transient (a proxy at a seal, a deploy) and back off.
    if (!r.ok) return FATAL_STATUS.has(r.status) ? { kind: 'fatal' } : { kind: 'retry' };
    const status = decodeStatus(await r.json());
    return status === null ? { kind: 'retry' } : { kind: 'ok', status };
  } catch {
    return { kind: 'retry' };
  } finally {
    clearTimeout(timer);
  }
}

/** The status, or `null` on any failure. */
export async function fetchStatus(get?: Get): Promise<PublicStatus | null> {
  const r = await readStatus(get);
  return r.kind === 'ok' ? r.status : null;
}

/** The first retry after a failed status read, at the latest (ms). */
export const FAIL_FIRST_MS = 2_000;

/** The slowest status poll during a seal (ms). */
export const SEAL_POLL_MAX_MS = 15_000;

/**
 * Whether a status answer lets the poll slow down: the run is sealing or
 * ended, so nothing changes for minutes (a seal takes many minutes, its
 * length set by the host and the run). The next
 * run is seen at once anyway: its welcome on the market stream, or a new run
 * id, restarts the poll.
 */
export const slowPoll = (s: PublicStatus): boolean => s.phase === 'sealing' || s.phase === 'ended';

/**
 * The poll's next delay: the base after an answer, doubled after a failure
 * or while the run is sealing, at most `maxMs`.
 */
export function nextPollDelay(
  lastMs: number | null,
  read: StatusRead,
  baseMs = 2_000,
  maxMs = 30_000,
): number | null {
  if (read.kind === 'fatal') return null;
  if (read.kind === 'ok' && !slowPoll(read.status)) return baseMs;
  // A failure after an answer is retried soon (at most FAIL_FIRST_MS), so a
  // slow poll (the login's 15 s) notices an outage in seconds; then it doubles.
  if (read.kind === 'retry' && lastMs === null) return Math.min(baseMs, FAIL_FIRST_MS, maxMs);
  // A seal polls at most every 15 s, so its end is seen soon (a failure backs off to `maxMs`).
  const cap = read.kind === 'ok' ? Math.min(maxMs, SEAL_POLL_MAX_MS) : maxMs;
  return Math.min(cap, lastMs === null ? baseMs : lastMs * 2);
}
