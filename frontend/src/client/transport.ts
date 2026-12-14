// What the clients need from a WebSocket and from time, injected so the
// store and client tests run with a fake WS and a scripted clock (ADR 0015
// decision 7; Option-Chain-OrderBook-FrontEnd.md, "Copy").

export interface Socket {
  send(text: string): void;
  close(): void;
  onopen: (() => void) | null;
  onmessage: ((text: string) => void) | null;
  onclose: (() => void) | null;
}

export type SocketFactory = (url: string) => Socket;

export interface Timers {
  now(): number;
  setTimeout(f: () => void, ms: number): unknown;
  clearTimeout(handle: unknown): void;
  /** A number in [0, 1) for the backoff jitter. */
  random(): number;
}

/** The browser's WebSocket behind `Socket`. */
export const browserSocket: SocketFactory = (url) => {
  const ws = new WebSocket(url);
  const socket: Socket = {
    send: (text) => {
      ws.send(text);
    },
    close: () => {
      ws.close();
    },
    onopen: null,
    onmessage: null,
    onclose: null,
  };
  ws.onopen = () => socket.onopen?.();
  ws.onmessage = (e: MessageEvent) => {
    if (typeof e.data === 'string') socket.onmessage?.(e.data);
  };
  ws.onclose = () => socket.onclose?.();
  return socket;
};

export const browserTimers: Timers = {
  now: () => performance.now(),
  setTimeout: (f, ms) => globalThis.setTimeout(f, ms),
  clearTimeout: (h) => {
    globalThis.clearTimeout(h as ReturnType<typeof setTimeout>);
  },
  random: () => Math.random(),
};

/** The gateway's WS URL on the page's own origin, or a configured TLS API origin. */
export function wsUrl(location: { protocol: string; host: string }, apiOrigin?: string): string {
  if (apiOrigin !== undefined && apiOrigin !== '') {
    const clean = apiOrigin.replace(/\/+$/, '');
    if (clean.startsWith('https://')) return `wss://${clean.slice('https://'.length)}/ws`;
    if (clean.startsWith('http://')) return `ws://${clean.slice('http://'.length)}/ws`;
  }
  return `${location.protocol === 'https:' ? 'wss:' : 'ws:'}//${location.host}/ws`;
}
