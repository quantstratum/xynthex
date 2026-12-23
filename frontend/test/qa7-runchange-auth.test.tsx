// @vitest-environment jsdom
// QA 45: a run change must not throw a cookie session (temporary account
// or Google) back to the login. Its gateway token lives 15 minutes and a
// run 20, so the reconnect of a run change sent an expired token, the
// gateway answered NotAuthorized and the app showed "Session ended ... ask
// the operator". The token is now renewed before it expires, on a
// reconnect that finds it old, and once after a refusal; the login only
// when /auth/me says the session is gone. QA 46: a run change says that
// positions and open orders do not carry over.
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { checkSession, mintGatewayToken } from '../src/client/auth';
import { SESSION_GONE } from '../src/client/connection';
import {
  DEFAULT_TTL_MS,
  RENEW_RETRY_MS,
  SessionTokens,
  type SessionCheck,
} from '../src/client/gatewayToken';
import { candleSource, MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import type { StatusRead } from '../src/client/status';
import type { Timers } from '../src/client/transport';
import { heldText, RunChangeNotice } from '../src/ui/RunStates';
import { TokenGate } from '../src/ui/TokenGate';
import { FakeNet, FakeTimers, type FakeSocket } from './fake';

const never = () => new Promise<StatusRead>(() => undefined);
/** Let the promise chains (fetch, mint, renewal) run. */
const flush = async () => {
  for (let i = 0; i < 20; i += 1) await Promise.resolve();
};

const TTL_S = 899;
const welcome = (runId: string) => ({
  type: 'welcome',
  protocol: 1,
  feed: 1,
  heartbeatMs: 0,
  account: 7,
  runId,
  cashDecimals: 6,
  xyzQuantum: '0.001',
});
const sessionInfo = {
  type: 'sessionInfo',
  session: 3,
  account: 7,
  cod: 'on',
  cashDecimals: 6,
  xyzQuantum: '0.001',
};
const sent = (s: FakeSocket) => s.sent as { type: string; [k: string]: unknown }[];
const helloToken = (s: FakeSocket) => sent(s).find((m) => m.type === 'hello')?.token;

/** The timers of a hidden tab: the clock runs, no timer fires. */
const throttled = (t: FakeTimers): Timers => ({
  now: () => t.now(),
  setTimeout: () => 0,
  clearTimeout: () => undefined,
  random: () => t.random(),
});

/** A scripted `xynthex-auth`: the mocked fetch of /auth/gateway-token and /auth/me. */
class FakeAuth {
  minted = 0;
  meCalls = 0;
  /** What POST /auth/gateway-token answers next: 200 with a token, or this status. */
  mintStatus = 200;
  /** What GET /auth/me answers. */
  meStatus = 200;
  constructor(private readonly clock: () => number) {}
  readonly fetch = (input: RequestInfo | URL, init?: RequestInit): Promise<Response> => {
    const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
    const json = (status: number, body: unknown) =>
      Promise.resolve(
        new Response(JSON.stringify(body), {
          status,
          headers: { 'Content-Type': 'application/json' },
        }),
      );
    if (url === '/auth/gateway-token' && init?.method === 'POST') {
      if (this.mintStatus !== 200) return json(this.mintStatus, { error: 'session expired' });
      this.minted += 1;
      return json(200, {
        token: `tok-${String(this.minted)}`,
        accountId: 7,
        senderCompId: 'ACC7',
        expiresAt: Math.floor(this.clock() / 1000) + TTL_S,
      });
    }
    if (url === '/auth/me') {
      this.meCalls += 1;
      return this.meStatus === 200
        ? json(200, { id: 'u', accountId: 7, kind: 'guest', expiresAt: null })
        : json(this.meStatus, { error: 'not signed in' });
    }
    return json(404, { error: 'not found' });
  };
}

let wall: FakeTimers;
let auth: FakeAuth;
beforeEach(() => {
  wall = new FakeTimers();
  // A real wall clock's scale: the token's expiresAt is in Unix seconds.
  wall.advance(1_800_000_000_000);
  wall.randomValue = 0;
  auth = new FakeAuth(() => wall.now());
  vi.stubGlobal('fetch', auth.fetch);
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

/** A cookie session's token source, as main.tsx builds it, over the mocked fetch. */
async function cookieSession(timers: Timers = wall): Promise<SessionTokens> {
  const first = await mintGatewayToken();
  return new SessionTokens(first, { mint: mintGatewayToken, session: checkSession, timers });
}

/** Both streams of the app on one cookie session, welcomed into run-a with an order session open. */
function signedIn(tokens: SessionTokens) {
  const net = new FakeNet();
  const options = { url: 'u', token: tokens.current(), tokens, socket: net.factory, timers: wall };
  const market = new MarketClient(options, () => Promise.reject(new Error('no REST')));
  const orders = new OrdersClient(options);
  market.onNewRun((runId) => {
    orders.newRun(runId);
  });
  orders.openSessionOnWelcome('on');
  market.start();
  orders.start();
  const [ms, os] = net.sockets;
  if (ms === undefined || os === undefined) throw new Error('no sockets');
  ms.open();
  ms.emit(welcome('run-a'));
  os.open();
  os.emit(welcome('run-a'));
  os.emit(sessionInfo);
  return { net, market, orders, ms, os };
}

describe('QA 45: the gateway token of a cookie session is renewed', () => {
  it('at 80% of its life, less the jitter, and only then', async () => {
    const tokens = await cookieSession();
    expect(tokens.current()).toBe('tok-1');
    wall.advance(TTL_S * 1000 * 0.8 - 1);
    await flush();
    expect(auth.minted).toBe(1);
    wall.advance(1);
    await flush();
    expect(auth.minted).toBe(2);
    expect(tokens.current()).toBe('tok-2');
    tokens.stop();
  });

  it('the jitter renews up to 5% of the life earlier', async () => {
    wall.randomValue = 0.999;
    const tokens = await cookieSession();
    wall.advance(TTL_S * 1000 * 0.751);
    await flush();
    expect(auth.minted).toBe(2);
    tokens.stop();
  });

  it('a hidden tab whose timer never fired renews when it shows again', async () => {
    const tokens = await cookieSession(throttled(wall));
    wall.advance(TTL_S * 1000 * 0.9);
    await flush();
    expect(auth.minted).toBe(1);
    tokens.visible();
    await flush();
    expect(auth.minted).toBe(2);
    // Fresh again: showing the tab does not mint again.
    tokens.visible();
    await flush();
    expect(auth.minted).toBe(2);
  });

  it('a clock far from the server assumes the server TTL', () => {
    const t = new SessionTokens(
      { token: 'x', expiresAt: 1 },
      {
        mint: () => Promise.reject(new Error()),
        session: () => Promise.resolve('active'),
        timers: wall,
      },
    );
    expect(t.renewDueAt() - wall.now()).toBe(DEFAULT_TTL_MS * 0.8);
    t.stop();
  });

  it('a failed renewal with the session alive retries later; a gone session ends it', async () => {
    const tokens = await cookieSession();
    const gone = vi.fn();
    tokens.onGone(gone);
    auth.mintStatus = 500;
    wall.advance(TTL_S * 1000);
    await flush();
    expect(auth.meCalls).toBe(1);
    expect(gone).not.toHaveBeenCalled();
    auth.mintStatus = 200;
    wall.advance(RENEW_RETRY_MS);
    await flush();
    expect(tokens.current()).toBe('tok-2');
    auth.mintStatus = 401;
    auth.meStatus = 401;
    expect(await tokens.renew('tok-2')).toEqual({ kind: 'gone' });
    expect(gone).toHaveBeenCalledTimes(1);
    expect(tokens.gone()).toBe(true);
  });

  it('a network failure of /auth/me never counts as a gone session', async () => {
    const check = await (async (): Promise<SessionCheck> => {
      vi.stubGlobal('fetch', () => Promise.reject(new TypeError('offline')));
      return checkSession();
    })();
    expect(check).toBe('unknown');
  });

  it('two streams refused together mint one token; one refused with an older token mints none', async () => {
    const tokens = await cookieSession();
    const [a, b] = await Promise.all([tokens.renew('tok-1'), tokens.renew('tok-1')]);
    expect(a).toEqual({ kind: 'token', token: 'tok-2' });
    expect(b).toEqual(a);
    expect(auth.minted).toBe(2);
    expect(await tokens.renew('tok-1')).toEqual({ kind: 'token', token: 'tok-2' });
    expect(auth.minted).toBe(2);
    tokens.stop();
  });
});

describe('QA 45 end to end: a run change outlives the token', () => {
  it('a renewal while connected closes no socket and no order session (no cancel on disconnect)', async () => {
    const tokens = await cookieSession();
    const { net, ms, os, orders } = signedIn(tokens);
    expect(helloToken(ms)).toBe('tok-1');
    expect(orders.account.sessionState()).toBe('open');
    const before = sent(os).length;
    wall.advance(TTL_S * 1000 * 0.8);
    await flush();
    expect(tokens.current()).toBe('tok-2');
    // Nothing on the wire: the token only counts at the next hello.
    expect(net.sockets.length).toBe(2);
    expect(ms.closed || os.closed).toBe(false);
    expect(sent(os).length).toBe(before);
    expect(orders.account.sessionState()).toBe('open');
    // The next connection sends the renewed token.
    ms.drop();
    wall.advance(60_000);
    await flush();
    const next = net.last();
    next.open();
    expect(helloToken(next)).toBe('tok-2');
    tokens.stop();
  });

  it('NotAuthorized on the run change reconnect renews once and retries silently', async () => {
    // A tab whose renewal timer never fired: the token runs out.
    const tokens = await cookieSession(throttled(wall));
    const { net, market, orders, ms } = signedIn(tokens);
    // The run ends 20 minutes in; the token lived 15.
    wall.advance(20 * 60_000);
    ms.drop();
    // The reconnect finds the token old and renews it first.
    wall.advance(60_000);
    await flush();
    expect(auth.minted).toBe(2);
    let s = net.last();
    s.open();
    expect(helloToken(s)).toBe('tok-2');
    // Revoked meanwhile: the gateway refuses it.
    s.emit({ type: 'error', reason: 'NotAuthorized' });
    await flush();
    expect(auth.minted).toBe(3);
    expect(market.fatal()).toBeNull();
    wall.advance(0);
    await flush();
    s = net.last();
    s.open();
    expect(helloToken(s)).toBe('tok-3');
    s.emit(welcome('run-b'));
    expect(market.fatal()).toBeNull();
    expect(market.welcomeMessage()?.runId).toBe('run-b');
    expect(orders.fatal()).toBeNull();
  });

  it('both streams reconnecting with an old token share one renewal', async () => {
    const tokens = await cookieSession(throttled(wall));
    const { net, ms, os } = signedIn(tokens);
    wall.advance(20 * 60_000);
    // The run change closes both streams; their reconnects find tok-1 old.
    ms.drop();
    os.drop();
    wall.advance(60_000);
    await flush();
    expect(auth.minted).toBe(2);
    const [m2, o2] = net.sockets.slice(-2);
    m2?.open();
    o2?.open();
    expect(helloToken(m2 as FakeSocket)).toBe('tok-2');
    expect(helloToken(o2 as FakeSocket)).toBe('tok-2');
  });

  it('a second refusal after the renewal is final', async () => {
    const tokens = await cookieSession();
    const { net, market, ms } = signedIn(tokens);
    ms.drop();
    wall.advance(60_000);
    await flush();
    let s = net.last();
    s.open();
    s.emit({ type: 'error', reason: 'NotAuthorized' });
    await flush();
    wall.advance(0);
    await flush();
    s = net.last();
    s.open();
    s.emit({ type: 'error', reason: 'NotAuthorized' });
    expect(market.fatal()).toBe('NotAuthorized');
    tokens.stop();
  });

  it('a session gone at /auth/me ends in the login, not the token form', async () => {
    const tokens = await cookieSession();
    const gone = vi.fn();
    tokens.onGone(gone);
    const { net, market, ms } = signedIn(tokens);
    auth.mintStatus = 401;
    auth.meStatus = 401;
    ms.drop();
    wall.advance(60_000);
    await flush();
    const s = net.last();
    s.open();
    s.emit({ type: 'error', reason: 'NotAuthorized' });
    await flush();
    wall.advance(0);
    await flush();
    expect(market.fatal()).toBe(SESSION_GONE);
    expect(gone).toHaveBeenCalledTimes(1);
  });

  it('a pasted token keeps the old behaviour: NotAuthorized is final, no renewal', async () => {
    const net = new FakeNet();
    const timers = new FakeTimers();
    const market = new MarketClient({ url: 'u', token: 'pasted', socket: net.factory, timers });
    market.start();
    net.last().open();
    net.last().emit(welcome('run-a'));
    net.last().drop();
    timers.advance(60_000);
    net.last().open();
    expect(helloToken(net.last())).toBe('pasted');
    net.last().emit({ type: 'error', reason: 'NotAuthorized' });
    await flush();
    expect(market.fatal()).toBe('NotAuthorized');
    expect(auth.minted).toBe(0);
  });

  it('candle history reads with the renewed token', async () => {
    const tokens = await cookieSession();
    const bearers: string[] = [];
    const source = candleSource(
      () => tokens.current(),
      (_url, init) => {
        bearers.push(init.headers.Authorization ?? '');
        return Promise.resolve({ ok: false, status: 404, json: () => Promise.resolve(null) });
      },
    );
    await source(1, null);
    wall.advance(TTL_S * 1000);
    await flush();
    await source(1, null);
    tokens.stop();
    expect(bearers).toEqual(['Bearer tok-1', 'Bearer tok-2']);
  });
});

describe('QA 45: the refused gate of a cookie session', () => {
  const gate = (onRenew?: () => void, revoked = { hadSession: true, cod: 'on' as const }) =>
    render(
      <TokenGate
        onToken={() => undefined}
        error="NotAuthorized"
        revoked={revoked}
        readPublicStatus={never}
        onRenew={onRenew}
      />,
    );

  it('never sends the user to the operator, and Try again renews', () => {
    const renew = vi.fn();
    gate(renew);
    const alert = screen.getByRole('alert');
    expect(alert.textContent).not.toMatch(/operator/);
    expect(alert.textContent).not.toMatch(/Paste a new token/);
    expect(alert.textContent).toMatch(/Try again to renew it from your sign in/);
    fireEvent.click(screen.getByRole('button', { name: 'Try again' }));
    expect(renew).toHaveBeenCalledTimes(1);
    // No "Paste your account token" dead end.
    expect(screen.queryByText('Paste your account token.')).toBeNull();
  });

  it('a pasted token keeps its copy and its paste prompt', () => {
    gate(undefined);
    expect(screen.getByRole('alert').textContent).toMatch(/ask the operator for one/);
    fireEvent.click(screen.getByRole('button', { name: 'Try again' }));
    expect(screen.getByText('Paste your account token.')).toBeTruthy();
  });
});

describe('QA 46: a run change says what does not carry over', () => {
  it('the landing says the market and the accounts continue, orders do not', () => {
    render(<TokenGate onToken={() => undefined} error={null} readPublicStatus={never} />);
    const text = document.body.textContent;
    expect(text).not.toMatch(/picks up where the last one ended/);
    expect(text).toMatch(
      /Prices, balances and open positions carry on from one run to the next; open orders and triggers end with each run\./,
    );
  });

  it('the landing says expiries settle inside a run (ADR 0025)', () => {
    render(<TokenGate onToken={() => undefined} error={null} readPublicStatus={never} />);
    expect(document.body.textContent).toMatch(
      /Futures and options that expire during a run settle at the expiry: their positions close at the settlement price and their orders end\./,
    );
  });

  it('counts what the account held', () => {
    expect(heldText(null)).toBeNull();
    expect(heldText({ positions: 0, orders: 0 })).toBeNull();
    expect(heldText({ positions: 1, orders: 1 })).toBe('1 position and 1 order');
    expect(heldText({ positions: 2, orders: 0 })).toBe('2 positions');
    expect(heldText({ positions: 0, orders: 3 })).toBe('3 orders');
    expect(heldText({ positions: 12, orders: 37 })).toBe('12 positions and 37 orders');
  });

  const E = '1806048000000000000';
  const snapshot = (orders: object[], positions: object[]) => ({
    type: 'accountSnapshot',
    id: 1,
    seq: '50',
    t: E,
    orders,
    positions,
    collateral: null,
    liquidation: null,
  });
  const order = {
    orderId: '7',
    clOrdId: '1',
    session: 3,
    instrument: 42,
    side: 'buy',
    price: '1',
    leaves: '1',
    cumQty: '0',
    status: 'new',
  };

  function ordersIn(runId: string) {
    const net = new FakeNet();
    const timers = new FakeTimers();
    const orders = new OrdersClient({ url: 'u', token: 't', socket: net.factory, timers });
    orders.start();
    net.last().open();
    net.last().emit(welcome(runId));
    return { net, timers, orders };
  }

  it('shows the old and new run, what was held, and dismisses', () => {
    const { net, orders } = ordersIn('aaaa1111-0000');
    net.last().emit(
      snapshot(
        [order],
        [
          { instrument: 42, lots: '3' },
          { instrument: 43, lots: '0' },
        ],
      ),
    );
    render(<RunChangeNotice orders={orders} />);
    expect(screen.queryByRole('status', { name: 'run changed' })).toBeNull();
    // The market side sees the new run first.
    act(() => {
      orders.newRun('bbbb2222-0000');
    });
    const notice = screen.getByRole('status', { name: 'run changed' });
    expect(notice.textContent).toContain(
      'Run aaaa·1111 ended: your 1 order was cancelled; your balances and 1 position carry on into run bbbb·2222',
    );
    // No settlement price: the client has none.
    expect(notice.textContent).not.toMatch(/settle|price/i);
    // This stream's own welcome of the new run does not replace it with empty counts.
    net.last().drop();
    act(() => {
      net.last().emit(welcome('bbbb2222-0000'));
    });
    expect(orders.runChange()?.held).toEqual({
      positions: 1,
      orders: 1,
      stops: 0,
      takeProfits: 0,
      unprotected: 0,
    });
    fireEvent.click(screen.getByRole('button', { name: 'Dismiss' }));
    expect(screen.queryByRole('status', { name: 'run changed' })).toBeNull();
  });

  const settledAtStart = {
    seq: '1',
    t: E,
    instrument: 0,
    lots: '3',
    price: '1010.3',
    cash: '1030000',
    atRunStart: 'XYZ-20270107-1000-C',
  };

  it('says how many held positions were settled at the run change (ADR 0026)', () => {
    const { net, timers, orders } = ordersIn('aaaa1111-0000');
    net.last().emit(
      snapshot(
        [],
        [
          { instrument: 42, lots: '3' },
          { instrument: 43, lots: '2' },
        ],
      ),
    );
    render(<RunChangeNotice orders={orders} />);
    act(() => {
      orders.newRun('bbbb2222-0000');
    });
    net.last().drop();
    timers.advance(60_000);
    net.last().open();
    act(() => {
      net.last().emit(welcome('bbbb2222-0000'));
    });
    act(() => {
      net.last().emit({
        ...snapshot([], [{ instrument: 5, lots: '2' }]),
        settled: [settledAtStart],
      });
    });
    const notice = screen.getByRole('status', { name: 'run changed' });
    expect(notice.textContent).toContain(
      'Run aaaa·1111 ended: your balances and 1 position carry on into run bbbb·2222; 1 position settled at the run change',
    );
  });

  it('a run change seen first on this stream says nothing it did not know', () => {
    const { net, timers, orders } = ordersIn('aaaa1111');
    render(<RunChangeNotice orders={orders} />);
    net.last().drop();
    timers.advance(60_000);
    net.last().open();
    act(() => {
      net.last().emit(welcome('cccc3333'));
    });
    // Nothing known held, no session opened in this tab: no count, no
    // Reopen, only Dismiss (QA 54).
    const notice = screen.getByRole('status', { name: 'run changed' });
    expect(notice.textContent).toBe(
      'New run started: your balances and positions carry on; open orders, stops and take profits end with each runDismiss',
    );
  });

  it('a run change seen first on this stream still says what was settled at it', () => {
    const { net, timers, orders } = ordersIn('aaaa1111');
    render(<RunChangeNotice orders={orders} />);
    net.last().drop();
    timers.advance(60_000);
    net.last().open();
    act(() => {
      net.last().emit(welcome('cccc3333'));
    });
    act(() => {
      net.last().emit({ ...snapshot([], []), settled: [settledAtStart] });
    });
    const notice = screen.getByRole('status', { name: 'run changed' });
    expect(notice.textContent).toBe(
      'New run started: your balances and positions carry on; open orders, stops and take profits end with each run; 1 position settled at the run changeDismiss',
    );
  });

  it('no notice without an account (the operator token)', () => {
    const net = new FakeNet();
    const timers = new FakeTimers();
    const orders = new OrdersClient({ url: 'u', token: 't', socket: net.factory, timers });
    orders.start();
    net.last().open();
    net.last().emit({ ...welcome('a'), account: null });
    orders.newRun('b');
    expect(orders.runChange()).toBeNull();
  });
});
