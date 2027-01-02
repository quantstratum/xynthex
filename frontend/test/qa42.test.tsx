// @vitest-environment jsdom
// QA batch 81. N61: a log out whose request failed showed the login as if
// done, while the cookie session stood and a reload entered the account
// again. N66: the browser's own errors reached the user.
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  AUTH_TIMEOUT_MS,
  AuthRequestError,
  depositFunds,
  startGuestAccount,
  type AuthUser,
} from '../src/client/auth';
import { ACCOUNT_ANSWER_MS, ACCOUNT_RETRY_MS, OrdersClient } from '../src/client/orders';
import { logoutFailed, resumeLabel, Root } from '../src/main';
import { openCloses, readAdlText, recordAdl } from '../src/store/adlBook';
import type { Instrument } from '../src/store/market';
import { publishedFromWire, type Lots, type Quanta } from '../src/units';
import { PhoneTradeBar } from '../src/ui/PhoneTradeBar';
import { guestLimitText } from '../src/ui/TokenGate';
import ui from '../src/ui/ui.module.css';
import { FakeNet, FakeTimers } from './fake';

vi.mock('../src/ui/App', () => ({
  App: ({ onLogout }: { onLogout: () => void }) => (
    <button type="button" onClick={onLogout}>
      leave
    </button>
  ),
}));

const guest: AuthUser = {
  id: 'u1',
  accountId: 100006,
  senderCompId: 'ACC100006',
  kind: 'guest',
  email: null,
  displayName: null,
  role: 'retail',
  cancelOnDisconnect: true,
  isAdmin: false,
  expiresAt: 1_797_328_800,
};

const welcome = {
  type: 'welcome',
  protocol: 1,
  feed: 1,
  heartbeatMs: 0,
  account: 100006,
  runId: 'r1',
  cashDecimals: 6,
  xyzQuantum: '0.001',
};

const snapshot = {
  type: 'accountSnapshot',
  id: 1,
  seq: '9',
  t: '1',
  orders: [],
  positions: [],
  collateral: null,
  liquidation: null,
};

/** A socket that opens and is welcomed at its first message. */
class WelcomingSocket {
  onopen: (() => void) | null = null;
  onmessage: ((e: { data: string }) => void) | null = null;
  onclose: (() => void) | null = null;
  private welcomed = false;
  constructor() {
    setTimeout(() => this.onopen?.(), 0);
  }
  send(): void {
    if (this.welcomed) return;
    this.welcomed = true;
    setTimeout(() => this.onmessage?.({ data: JSON.stringify(welcome) }), 0);
  }
  close(): void {
    // Nothing to close.
  }
}

const json = (body: unknown, status = 200) =>
  Promise.resolve(new Response(JSON.stringify(body), { status }));
const badGateway = () => Promise.resolve(new Response('<html>bad</html>', { status: 502 }));
const offline = () => Promise.reject(new TypeError('Failed to fetch'));

let answers: Record<string, () => Promise<Response>> = {};
let calls: string[] = [];

beforeEach(() => {
  calls = [];
  answers = {
    '/auth/config': () =>
      json({
        googleEnabled: false,
        guestEnabled: true,
        apiOrigin: '',
        fixEndpoint: '',
        sbeOeEndpoint: '',
        sbeMdEndpoint: '',
      }),
    '/auth/me': () => json(guest),
    '/auth/gateway-token': () =>
      json({
        token: 'gw-token',
        accountId: guest.accountId,
        senderCompId: guest.senderCompId,
        expiresAt: Math.floor(Date.now() / 1000) + 900,
      }),
    '/auth/logout': () => json({ ok: true }),
  };
  vi.stubGlobal('WebSocket', WelcomingSocket);
  vi.stubGlobal(
    'fetch',
    vi.fn((url: string) => {
      calls.push(url);
      return answers[url]?.() ?? json({ error: 'not here' }, 404);
    }),
  );
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const leave = async () => {
  render(<Root />);
  fireEvent.click(await screen.findByRole('button', { name: 'leave' }, SLOW));
};

/** The first render loads the screen's module: more than a second on a busy machine. */
const SLOW = { timeout: 10_000 };

describe('a log out and what the browser keeps of the account', () => {
  it('removes the ADL closes not dismissed, as the log out starts', async () => {
    const one = publishedFromWire('1');
    const perp = { symbol: 'XYZ-PERP', tick: one, lot: one, contractSize: one } as Instrument;
    const close = {
      acctSeq: 1n,
      t: 1n,
      instrument: 42,
      side: 'buy' as const,
      lots: 3n as Lots,
      position: 0n,
      cash: 1n as Quanta,
      atMark: true,
      replayed: false,
    };
    const kept = () => openCloses(readAdlText(guest.accountId)).length;
    recordAdl(guest.accountId, 'r1', 6, [close], () => perp);
    expect(kept()).toBe(1);
    await leave();
    expect(kept()).toBe(0);
  });
});

describe('a log out the service did not confirm (QA N61)', () => {
  it.each([
    ['a proxy error', badGateway],
    ['a rate limit', () => json({ error: 'rate limited' }, 429)],
    ['no network', offline],
  ])('%s: says the account stands, and offers to try again', async (_, answer) => {
    answers['/auth/logout'] = answer;
    await leave();
    expect(await screen.findByText(logoutFailed(guest))).toBeTruthy();
    expect(screen.getByRole('button', { name: resumeLabel(guest) })).toBeTruthy();
    answers['/auth/logout'] = () => json({ ok: true });
    fireEvent.click(screen.getByRole('button', { name: 'Log out again' }));
    await vi.waitFor(() => {
      expect(screen.queryByRole('button', { name: 'Log out again' })).toBeNull();
      expect(screen.queryByText('Logging out…')).toBeNull();
    });
    expect(screen.queryByRole('button', { name: resumeLabel(guest) })).toBeNull();
    expect(calls.filter((c) => c === '/auth/logout')).toHaveLength(2);
  });

  it('a new temporary account waits for the old one to be deleted (QA N72)', async () => {
    answers['/auth/logout'] = badGateway;
    answers['/auth/guest'] = () => json({ ...guest, id: 'u2', accountId: 100007 });
    await leave();
    await screen.findByText(logoutFailed(guest));
    const start = () =>
      screen.getByRole('button', { name: 'Continue with Temporary Account (24h)' });
    // One primary action: the log out.
    expect(start().className).toContain(ui.secondaryButton);
    expect(screen.getByRole('button', { name: 'Log out again' }).className).not.toContain(
      ui.secondaryButton,
    );
    fireEvent.click(start());
    await vi.waitFor(() => {
      expect(calls.filter((c) => c === '/auth/logout')).toHaveLength(2);
      expect(screen.getByText(logoutFailed(guest))).toBeTruthy();
    });
    expect(calls).not.toContain('/auth/guest');
    answers['/auth/logout'] = () => json({ ok: true });
    await vi.waitFor(() => {
      expect(start().getAttribute('aria-disabled')).toBe('false');
    });
    fireEvent.click(start());
    expect(await screen.findByRole('button', { name: 'leave' }, SLOW)).toBeTruthy();
    expect(calls.indexOf('/auth/guest')).toBeGreaterThan(calls.lastIndexOf('/auth/logout'));
  });

  it('done with its answer lost: the login, with no warning', async () => {
    answers['/auth/logout'] = () => {
      answers['/auth/me'] = () => json({ error: 'no session' }, 401);
      return offline();
    };
    await leave();
    await vi.waitFor(() => {
      expect(calls.filter((c) => c === '/auth/me')).toHaveLength(2);
      expect(screen.queryByText('Logging out…')).toBeNull();
    });
    expect(screen.queryByText(logoutFailed(guest))).toBeNull();
    expect(screen.queryByRole('button', { name: resumeLabel(guest) })).toBeNull();
  });
});

describe('errors of the auth service in plain words (QA N66)', () => {
  const failed = async (p: Promise<unknown>): Promise<AuthRequestError> => {
    const e: unknown = await p.then(
      () => null,
      (x: unknown) => x,
    );
    expect(e).toBeInstanceOf(AuthRequestError);
    return e as AuthRequestError;
  };

  it("a proxy's page, no network and a rate limit", async () => {
    answers['/auth/guest'] = badGateway;
    expect((await failed(startGuestAccount())).message).toBe(
      'The service is not available (HTTP 502). Try again in a moment.',
    );
    answers['/auth/guest'] = offline;
    expect((await failed(startGuestAccount())).message).toBe(
      'The service did not answer. Check your connection and try again.',
    );
    answers['/auth/guest'] = () =>
      Promise.resolve(new Response('slow down', { status: 429, headers: { 'Retry-After': '7' } }));
    expect((await failed(startGuestAccount())).message).toBe(
      'Too many requests. Try again in 7 s.',
    );
    answers['/auth/guest'] = () => json({ error: 'rate limited' }, 429);
    expect((await failed(startGuestAccount())).message).toBe(
      'Too many requests. Try again in a moment.',
    );
  });

  it('too many new temporary accounts: counts down, then offers it again (T15)', async () => {
    answers['/auth/me'] = () => json({ error: 'no session' }, 401);
    answers['/auth/guest'] = () =>
      Promise.resolve(
        new Response(JSON.stringify({ error: 'too many' }), {
          status: 429,
          headers: { 'Retry-After': '2' },
        }),
      );
    render(<Root />);
    const start = await screen.findByRole('button', {
      name: 'Continue with Temporary Account (24h)',
    });
    await vi.waitFor(() => {
      expect(start.hasAttribute('disabled')).toBe(false);
    });
    start.focus();
    fireEvent.click(start);
    // Announced once, with the first seconds; the count that is seen is not.
    const said = await screen.findByRole('alert');
    expect(said.textContent).toBe(guestLimitText(2, false));
    expect(start.getAttribute('aria-disabled')).toBe('true');
    expect(document.activeElement).toBe(start);
    fireEvent.click(start);
    await vi.waitFor(() => {
      expect(screen.getByText(/Try again in 1\ss\./)).toBeTruthy();
    }, SLOW);
    expect(said.textContent).toBe(guestLimitText(2, false));
    expect(await screen.findByText('You can try again now.', {}, SLOW)).toBeTruthy();
    expect(screen.queryByRole('alert')).toBeNull();
    expect(start.getAttribute('aria-disabled')).toBe('false');
    expect(calls.filter((c) => c === '/auth/guest')).toHaveLength(1);
    expect(guestLimitText(60, true)).toBe(
      'Too many new temporary accounts from your network. Try again in 60\u00a0s, or continue with Google.',
    );
  });

  it('too many new temporary accounts with no wait given: said, and the button stays (T15)', async () => {
    answers['/auth/me'] = () => json({ error: 'no session' }, 401);
    answers['/auth/guest'] = () => json({ error: 'too many' }, 429);
    render(<Root />);
    const start = await screen.findByRole('button', {
      name: 'Continue with Temporary Account (24h)',
    });
    await vi.waitFor(() => {
      expect(start.hasAttribute('disabled')).toBe(false);
    });
    fireEvent.click(start);
    expect((await screen.findByRole('alert')).textContent).toBe(
      'Too many new temporary accounts from your network. Try again in a minute.',
    );
    expect(start.getAttribute('aria-disabled')).toBe('false');
  });

  it("the service's own reason stays, and only a lost answer is unsure", async () => {
    answers['/auth/deposit'] = () => json({ error: 'the market is sealing' }, 409);
    const refused = await failed(depositFunds(1n, 0n));
    expect([refused.message, refused.unsure]).toEqual(['the market is sealing', false]);
    answers['/auth/deposit'] = offline;
    expect((await failed(depositFunds(1n, 0n))).unsure).toBe(true);
  });

  it('a request with no answer is given up', async () => {
    vi.useFakeTimers();
    vi.stubGlobal(
      'fetch',
      (_: string, init: RequestInit) =>
        new Promise((__, reject) => {
          init.signal?.addEventListener('abort', () => {
            reject(new DOMException('aborted', 'AbortError'));
          });
        }),
    );
    const e = failed(startGuestAccount());
    await act(() => vi.advanceTimersByTimeAsync(AUTH_TIMEOUT_MS));
    expect((await e).unsure).toBe(true);
  });
});

describe('an account view that did not come (QA N68)', () => {
  const connect = () => {
    const net = new FakeNet();
    const timers = new FakeTimers();
    const orders = new OrdersClient({ url: 'u', token: 't', socket: net.factory, timers });
    orders.start();
    net.last().open();
    net.last().emit(welcome);
    const asked = () =>
      net
        .last()
        .sent.map((m) => m as { type: string; id: number })
        .filter((m) => m.type === 'subscribe');
    return { net, timers, orders, asked };
  };

  it('refused by a busy hub, it is asked for again, waiting longer each time', () => {
    const { net, timers, asked } = connect();
    expect(asked()).toHaveLength(1);
    const refuse = () => {
      net.last().emit({ type: 'error', id: asked().at(-1)?.id, reason: 'IngressFull:hub' });
    };
    refuse();
    timers.advance(ACCOUNT_RETRY_MS);
    expect(asked()).toHaveLength(2);
    refuse();
    timers.advance(ACCOUNT_RETRY_MS);
    expect(asked()).toHaveLength(2);
    timers.advance(ACCOUNT_RETRY_MS);
    expect(asked()).toHaveLength(3);
  });

  it('with no answer it is asked for again, and a stopped client asks no more', () => {
    const { timers, orders, asked } = connect();
    timers.advance(ACCOUNT_ANSWER_MS);
    expect(asked()).toHaveLength(2);
    orders.stop();
    timers.advance(ACCOUNT_ANSWER_MS * 3);
    expect(asked()).toHaveLength(2);
  });

  it('once here it is not asked for again', () => {
    const { net, timers, asked } = connect();
    net.last().emit(snapshot);
    timers.advance(ACCOUNT_ANSWER_MS * 3);
    expect(asked()).toHaveLength(1);
  });
});

describe("the phone's Buy and Sell", () => {
  it('lead to the ticket on their side, and go while it is in view', () => {
    let seen: (entries: { isIntersecting: boolean }[]) => void = () => undefined;
    vi.stubGlobal(
      'IntersectionObserver',
      class {
        constructor(cb: typeof seen) {
          seen = cb;
        }
        observe(): void {
          // Told by the test.
        }
        disconnect(): void {
          // Nothing held.
        }
      },
    );
    const onSide = vi.fn();
    render(
      <>
        <section id="ticket" />
        <PhoneTradeBar ticketId="ticket" onSide={onSide} />
      </>,
    );
    fireEvent.click(screen.getByRole('button', { name: 'Buy' }));
    fireEvent.click(screen.getByRole('button', { name: 'Sell' }));
    expect(onSide.mock.calls).toEqual([['buy'], ['sell']]);
    act(() => {
      seen([{ isIntersecting: true }]);
    });
    expect(screen.queryByRole('button', { name: 'Buy' })).toBeNull();
  });
});
