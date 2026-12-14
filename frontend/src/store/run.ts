// The run state (XM8-02): a small state machine over what the market
// connection reports. No React and no DOM.
//
//   starting --definitions live, not sealed--> live
//   starting | live --runStatus.sealed or runEnded--> sealing
//   sealing --welcome with another runId--> starting
//   live --reconnect (same run)--> live (the reconnect banner)
//
// A welcome from another run resets the market store (`MarketClient`),
// which clears `runEnded` and the run status: the machine then reads
// `starting` again. The reconnect itself is the client's (backoff after
// `runEnded`, unchanged); this only names the phase the header shows.

import type { StreamState } from './market';
import type { Status, Unknown } from '../wire/messages';
import type { Phase } from '../wire/messages';

export type RunPhase = 'starting' | 'live' | 'sealing';

export interface RunInput {
  /** A welcome arrived on the current connection or an earlier one of this run. */
  readonly welcomed: boolean;
  /** The instrument list (`definitionsEnd`) is current. */
  readonly definitions: StreamState;
  /** The last `runStatus.sealed`, `null` before the first notice. */
  readonly sealed: boolean | null;
  /** `runEnded` was received in this run. */
  readonly ended: boolean;
  /**
   * This run was live on this client before (same `runId`): a reconnect
   * keeps the phase live and the UI shows the reconnect banner instead of
   * the starting checklist (the design's Run States page).
   */
  readonly liveBefore?: boolean;
  /** The run phase the gateway reports (`runStatus.phase`, XM8-BE1), if any. */
  readonly runPhase?: Phase | undefined;
  /** The phase of the public status (`/api/v1/status`), polled while the stream is down or the run ended. */
  readonly publicPhase?: Phase | null;
}

/** How long the Starting state stays on screen at least, so a quick start is still seen (ms). */
export const STARTING_MIN_MS = 1_500;

/**
 * The phase the pill shows: `phase`, except that Starting stays for
 * `STARTING_MIN_MS` after it was first shown (`startingAt`, ms). Only the
 * pill holds it; order entry follows `phase`, so the user is not blocked.
 */
export function shownPhase(phase: RunPhase, startingAt: number | null, now: number): RunPhase {
  if (phase !== 'live' || startingAt === null) return phase;
  return now - startingAt < STARTING_MIN_MS ? 'starting' : phase;
}

/** The phase the header shows (see the diagram above). */
export function runPhase(i: RunInput): RunPhase {
  // The next run is starting while this client still holds the ended one.
  if (i.ended || i.sealed === true) return i.publicPhase === 'starting' ? 'starting' : 'sealing';
  // The driver's run is over: nothing more is admitted, though the seal is not read yet.
  if (i.runPhase === 'sealing' || i.runPhase === 'ended') return 'sealing';
  if (i.runPhase === 'starting') return 'starting';
  if (i.liveBefore === true) return 'live';
  if (!i.welcomed || i.definitions !== 'live') return 'starting';
  return 'live';
}

/** Why order entry is closed, or `null` when an order may be sent. */
export function entryClosed(phase: RunPhase, status: Status | Unknown | undefined): string | null {
  if (phase === 'sealing') return 'Market closed: the run is sealing. Orders open in the next run.';
  if (phase === 'starting') return 'Market not open yet: waiting for the run to start.';
  if (status === undefined) return null;
  if (typeof status !== 'string')
    return `Instrument status unknown (${status.unknown}): no orders.`;
  if (status !== 'Active') return `Instrument ${status.toLowerCase()}: no orders.`;
  return null;
}

/**
 * Why a trigger (Stop, TP/SL) may not be placed, in the ticket's words, or
 * `null`: the venue takes triggers on a halted instrument (they wait for
 * it), not on one settling or expired, nor in an unknown state.
 */
export function triggerClosed(status: Status | Unknown | undefined): string | null {
  if (status === undefined || status === 'Active' || status === 'Halted') return null;
  return entryClosed('live', status);
}
