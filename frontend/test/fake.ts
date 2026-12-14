// A fake WS and a scripted clock for the client and store tests (ADR 0015
// decision 7: "a fake WS client that has emit()").

import type { Socket, SocketFactory, Timers } from '../src/client/transport';

export class FakeSocket implements Socket {
  readonly sent: unknown[] = [];
  closed = false;
  onopen: (() => void) | null = null;
  onmessage: ((text: string) => void) | null = null;
  onclose: (() => void) | null = null;

  constructor(readonly url: string) {}

  send(text: string): void {
    this.sent.push(JSON.parse(text));
  }

  close(): void {
    this.closed = true;
  }

  /** The server side: open, emit a frame, drop. */
  open(): void {
    this.onopen?.();
  }

  emit(frame: object): void {
    this.onmessage?.(JSON.stringify(frame));
  }

  drop(): void {
    this.onclose?.();
  }
}

export class FakeNet {
  readonly sockets: FakeSocket[] = [];
  readonly factory: SocketFactory = (url) => {
    const s = new FakeSocket(url);
    this.sockets.push(s);
    return s;
  };

  last(): FakeSocket {
    const s = this.sockets[this.sockets.length - 1];
    if (!s) throw new Error('no socket');
    return s;
  }
}

export class FakeTimers implements Timers {
  private t = 0;
  private nextId = 1;
  private readonly pending = new Map<number, { at: number; f: () => void }>();
  randomValue = 0.5;

  now(): number {
    return this.t;
  }

  setTimeout(f: () => void, ms: number): unknown {
    const id = this.nextId++;
    this.pending.set(id, { at: this.t + ms, f });
    return id;
  }

  clearTimeout(handle: unknown): void {
    this.pending.delete(handle as number);
  }

  random(): number {
    return this.randomValue;
  }

  /** Advance the clock, running due timers in order. */
  advance(ms: number): void {
    const end = this.t + ms;
    for (;;) {
      let due: [number, { at: number; f: () => void }] | null = null;
      for (const e of this.pending) if (e[1].at <= end && (!due || e[1].at < due[1].at)) due = e;
      if (!due) break;
      this.pending.delete(due[0]);
      this.t = due[1].at;
      due[1].f();
    }
    this.t = end;
  }
}

export const released = (feedSeq: number) => ({
  feedSeq: String(feedSeq),
  releaseT: String(feedSeq * 1000),
});

export function definition(
  id: number,
  symbol: string,
  kind: string,
  defSeq: number,
  extra: object = {},
) {
  return {
    type: 'instrumentDefinition',
    ...released(1),
    defSeq: String(defSeq),
    eventT: '1',
    instrument: id,
    symbol,
    kind,
    underlying: 'XYZ',
    quote: 'USDC',
    settlement: 'USDC',
    contractSize: '1',
    tick: '0.5',
    lot: '0.01',
    minQty: '1',
    maxQty: '1000',
    feeSchedule: 1,
    expiry: '0',
    listingTime: '0',
    strike: '0',
    putCall: 'None',
    status: 'Active',
    ...extra,
  };
}

/** The ticket's submit button: its accessible name is its visible label ("Buy 0.01 XYZ-PERP @ 1500"). */
export const SEND = /^(Buy|Sell) (?!\/)/;

/**
 * An option forward: the chain places its strikes window around the ATM
 * it gives (before one arrives the window is empty).
 */
export const forward = (
  expiry: string,
  value: string,
  also: readonly (readonly [string, string])[] = [],
  feedSeq = 3,
) => ({
  type: 'refSnapshot',
  ...released(feedSeq),
  refSeq: '1',
  index: { eventT: '1', value, stale: false },
  forwards: [[expiry, value] as const, ...also].map(([e, v]) => ({
    expiry: e,
    eventT: '1',
    value: v,
  })),
  fixings: [],
});
