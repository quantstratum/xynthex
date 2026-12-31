import { useEffect, useRef, useState, useSyncExternalStore } from 'react';
import { flushSync } from 'react-dom';
import {
  nextPollDelay,
  readStatus,
  slowPoll,
  type PublicStatus,
  type StatusRead,
} from '../client/status';
import type { MarketStore } from '../store/market';
import type { Phase } from '../wire/messages';
import { shownPhase, STARTING_MIN_MS, type RunPhase } from '../store/run';

/** Re-render when `key` changes in the store, and only then. */
export function useStoreKey(store: MarketStore, key: string): number {
  return useSyncExternalStore(
    (listener) => store.subscribe(key, listener),
    () => store.version(key),
  );
}

/** Re-render when any of `keys` changes in the store (none while there is no store). */
export function useStoreKeys(store: MarketStore | undefined, keys: readonly string[]): string {
  return useSyncExternalStore(
    (listener) => {
      const off = store === undefined ? [] : keys.map((k) => store.subscribe(k, listener));
      return () => {
        for (const f of off) f();
      };
    },
    () => (store === undefined ? '' : keys.map((k) => String(store.version(k))).join(' ')),
  );
}

/**
 * The polling state of one status reader (one gateway), kept outside the
 * effect: the effect restarts each time `active` flips (every seal
 * reconnect), and a refusal must stop polling for the page's life, or
 * until another run, not just until the next restart. The backoff too.
 */
interface PollState {
  run: string | null;
  fatal: boolean;
  last: number | null;
  /** When the next read is due (`Date.now()`), so a restart waits only what is left. */
  due: number | null;
  /** The read in flight, shared: a restart waits for it instead of starting a second. */
  inflight: { read: Promise<StatusRead>; next: number | null } | null;
  /** The last read failed: a first failure after any answer retries soon. */
  failing: boolean;
}
const polls = new WeakMap<() => Promise<StatusRead>, PollState>();

function pollState(read: () => Promise<StatusRead>, run: string | null): PollState {
  let s = polls.get(read);
  if (s === undefined || s.run !== run) {
    // A new run (its welcome) gets a fresh try.
    s = { run, fatal: false, last: null, due: null, inflight: null, failing: false };
    polls.set(read, s);
  }
  return s;
}

/**
 * Poll the public run status while `active` (the stream down or the run
 * ended); `null` otherwise. One read at a time, each with a timeout; every
 * `everyMs` after an answer, backing off to 30 s on failures, and stopping
 * on a refusal. The answer is dropped when polling stops, so a stale
 * `starting` from one gap never shows at the next run's end.
 */
export function usePublicStatus(
  active: boolean,
  everyMs = 2_000,
  read: () => Promise<StatusRead> = readStatus,
  run: string | null = null,
  /** Keep the last answer while not active (a hidden tab's pause), not `null`. */
  keep = false,
  /** Told of every read: an answer, a failed read, or a refusal (polling stops). */
  onRead?: (kind: StatusRead['kind']) => void,
): PublicStatus | null {
  // The latest callback, without restarting the poll when it changes.
  const told = useRef(onRead);
  useEffect(() => {
    told.current = onRead;
  });
  const [status, setStatus] = useState<PublicStatus | null>(null);
  useEffect(() => {
    if (!active) return;
    const state = pollState(read, run);
    if (state.fatal) return;
    let live = true;
    let timer: ReturnType<typeof setTimeout> | null = null;
    // One read at a time per gateway, across restarts: a pending read is
    // joined, and its answer updates the shared state once.
    const once = () => {
      let flight = state.inflight;
      if (flight === null) {
        const f: { read: Promise<StatusRead>; next: number | null } = {
          // A rejecting reader counts as a failed read, never a stuck flight.
          read: read().catch((): StatusRead => ({ kind: 'retry' })),
          next: null,
        };
        void f.read.then((r) => {
          if (r.kind === 'fatal') state.fatal = true;
          // The first failure after an answer (a seal's slow poll too)
          // starts the failure backoff afresh, at its short first retry.
          const first = r.kind === 'retry' && !state.failing;
          f.next = nextPollDelay(first ? null : state.last, r, everyMs);
          state.failing = r.kind !== 'ok';
          // A live or starting answer polls at the base rate; a failure or a
          // seal keeps its growing delay (and a restart waits it out).
          state.last = r.kind === 'ok' && !slowPoll(r.status) ? null : f.next;
          state.due = state.last === null ? null : Date.now() + state.last;
          if (state.inflight === f) state.inflight = null;
        });
        state.inflight = f;
        flight = f;
      }
      const joined = flight;
      void joined.read.then((r) => {
        if (!live) return;
        if (r.kind === 'ok') setStatus(r.status);
        told.current?.(r.kind);
        if (joined.next !== null) timer = setTimeout(once, joined.next);
      });
    };
    // A restart joins a pending read, or waits out a backoff.
    if (state.inflight !== null || state.due === null) once();
    else timer = setTimeout(once, Math.max(0, state.due - Date.now()));
    return () => {
      live = false;
      if (timer !== null) clearTimeout(timer);
      if (!keep) setStatus(null);
    };
  }, [active, everyMs, read, run, keep]);
  return active || keep ? status : null;
}

/**
 * A status that turns to starting or live while the market stream is down:
 * the gateway (or the next run) is up, so reconnect now instead of at the
 * end of the socket's own backoff. An unknown phase (no status while the
 * stream is open, or a failed read during an outage) is forgotten, so a
 * gateway that comes back counts as a change every time.
 *
 * While the stream holds a persistent fault (`held`: a frame it cannot
 * read, or a stale stream), only a seal or an end seen since the last retry
 * lets an up phase retry at once: the gateway answers live after every
 * drop, and a fault after every welcome would otherwise reconnect at once,
 * again and again, instead of backing off.
 */
export function useReconnectOnStart(
  phase: Phase | null | undefined,
  streamDown: boolean,
  retry: () => void,
  held = false,
): void {
  const last = useRef<Phase | null>(null);
  const sealSeen = useRef(false);
  useEffect(() => {
    const up = (p: Phase | null) => p === 'starting' || p === 'live';
    if (phase === null || phase === undefined) {
      last.current = null;
      return;
    }
    const was = last.current;
    last.current = phase;
    if (!up(phase)) {
      sealSeen.current = true;
      return;
    }
    if (!streamDown || up(was)) return;
    if (held && !sealSeen.current) return;
    sealSeen.current = false;
    retry();
  }, [phase, streamDown, retry, held]);
}

/**
 * Whether the Starting state is still held on screen: true for
 * `STARTING_MIN_MS` after `phase` leaves `starting` for `live`, so a quick
 * start is seen. It never blocks: only the pill reads it.
 *
 * The hold is derived in the render that sees the phase change (state
 * adjusted during render), so the pill never shows one frame of LIVE
 * before it: a timer only ends it.
 */
export function useStartingHold(phase: RunPhase, now: () => number = Date.now): boolean {
  const [track, setTrack] = useState<{
    phase: RunPhase;
    since: number | null;
    until: number | null;
  }>(() => ({ phase, since: phase === 'starting' ? now() : null, until: null }));
  if (track.phase !== phase) {
    const t = now();
    if (phase === 'starting') setTrack({ phase, since: track.since ?? t, until: null });
    else {
      const until =
        phase === 'live' &&
        track.since !== null &&
        shownPhase('live', track.since, t) === 'starting'
          ? track.since + STARTING_MIN_MS
          : null;
      setTrack({ phase, since: null, until });
    }
  }
  const [ended, setEnded] = useState<number | null>(null);
  useEffect(() => {
    if (track.until === null) return;
    const until = track.until;
    const off = setTimeout(
      () => {
        setEnded(until);
      },
      Math.max(0, until - now()),
    );
    return () => {
      clearTimeout(off);
    };
  }, [track.until, now]);
  return track.until !== null && ended !== track.until;
}

/** The compact layout's last width: the three columns start one pixel past it (App.module.css). */
export const COMPACT_MAX_PX = 1563;
const COMPACT = `(max-width: ${String(COMPACT_MAX_PX)}px), (height < 640px)`;

/** Whether a media query matches now, re-read when it changes (false without `matchMedia`). */
export function useMedia(query: string): boolean {
  return useSyncExternalStore(
    (l) => {
      if (typeof matchMedia !== 'function') return () => undefined;
      const m = matchMedia(query);
      m.addEventListener('change', l);
      return () => {
        m.removeEventListener('change', l);
      };
    },
    () => typeof matchMedia === 'function' && matchMedia(query).matches,
  );
}

/**
 * The compact layout (windows up to 1563 px wide; the 1280 x 800 frame is
 * one). A window under 640 px high too, at any width: stacked, the tape and
 * the depth beside the book left it no level (QA N142).
 */
export function useCompact(): boolean {
  return useMedia(COMPACT);
}

/** Whether the account panel has no room for the Positions table's every column. */
export function useNarrowPositions(): boolean {
  return useMedia('(width < 1440px)');
}

/** Whether the chain stacks its contract and ticket under the table (OptionsChain.module.css). */
export function useStackedChain(): boolean {
  return useMedia('(width < 1024px)');
}

/** Whether Trade's panels stack and the page scrolls (App.module.css: under 760 px wide or 640 px high). */
export function usePhone(): boolean {
  return useMedia('(width < 760px), (height < 640px)');
}

/** Between `beforeprint` and `afterprint` (a print dialog's preview). */
let printEvent = false;

/**
 * Whether the page is being printed: between `beforeprint` and
 * `afterprint`, or while the print media query matches (a headless PDF,
 * print emulation). What only shows on demand on screen (the compact
 * account panel's rows) shows in print.
 */
export function usePrinting(): boolean {
  return useSyncExternalStore(
    (l) => {
      // At once: a print dialog captures the page with no task or frame
      // after `beforeprint`, so a render React schedules never shows.
      const before = () => {
        printEvent = true;
        flushSync(l);
      };
      const after = () => {
        printEvent = false;
        l();
      };
      window.addEventListener('beforeprint', before);
      window.addEventListener('afterprint', after);
      const m = typeof matchMedia === 'function' ? matchMedia('print') : null;
      const change = () => {
        flushSync(l);
      };
      m?.addEventListener('change', change);
      return () => {
        window.removeEventListener('beforeprint', before);
        window.removeEventListener('afterprint', after);
        m?.removeEventListener('change', change);
      };
    },
    () => printEvent || (typeof matchMedia === 'function' && matchMedia('print').matches),
  );
}

/** Whether the page is visible (`document.hidden` false), re-read on `visibilitychange`. */
export function useDocumentVisible(): boolean {
  return useSyncExternalStore(
    (l) => {
      document.addEventListener('visibilitychange', l);
      return () => {
        document.removeEventListener('visibilitychange', l);
      };
    },
    () => !document.hidden,
  );
}

/** Whether the main pointer is a finger: the help says Tap, not Click. */
export function useCoarsePointer(): boolean {
  return useMedia('(pointer: coarse)');
}
