// @vitest-environment jsdom
// QA round 8, while the next run waits in "starting" for the verifier
// (serve holds while closed runs are pending): (a) the Starting card says
// what it waits for and for how long, from the public status (the WS
// runStatus does not carry waitingFor); (b) the header does not say the
// market is live while there is none; (c) no "SIM 1970-01-01" before the
// run has a time. QA 52: an order session open refused IngressFull is
// retried by itself with backoff and jitter, and the header says "orders
// live" only with a session open.
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { MarketClient } from '../src/client/market';
import {
  BUSY_BACKOFF_MS,
  BUSY_RETRIES,
  BUSY_RETRY_CAP_MS,
  busyRetryMs,
  OrdersClient,
} from '../src/client/orders';
import type { PublicStatus } from '../src/client/status';
import { App } from '../src/ui/App';
import { Clock } from '../src/ui/Clock';
import { elapsedText, startCountdown } from '../src/ui/RunStates';
import {
  marketDisplay,
  ordersDisplay,
  StreamIndicator,
  StreamSummary,
  TopBar,
} from '../src/ui/Shell';
import { TicketPanel } from '../src/ui/Trading';
import type { Instrument } from '../src/store/market';
import { publishedFromWire } from '../src/units';
import { FakeNet, FakeTimers, type FakeSocket } from './fake';

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  history.replaceState(null, '', '#');
});

const welcome = (runId = '02273ead-795f') => ({
  type: 'welcome',
  protocol: 1,
  feed: 1,
  heartbeatMs: 0,
  account: 7,
  runId,
  cashDecimals: 6,
  xyzQuantum: '0.001',
});
const sent = (s: FakeSocket) => s.sent as { type: string; [k: string]: unknown }[];
const opens = (s: FakeSocket) => sent(s).filter((m) => m.type === 'openSession');

const waiting: PublicStatus = {
  phase: 'starting',
  runId: '02273ead-795f',
  sealed: false,
  waitingFor: 'verification',
  waitingOn: 'a2794eec-0000',
};

describe('QA r8 a: the Starting card says what it waits for', () => {
  it('the run it waits on and the time waited, no ETA', () => {
    expect(startCountdown(waiting, 200_000, 20_000)).toBe(
      'Waiting for run a279·4eec to finish verifying · 3 min 00 s',
    );
    expect(startCountdown(waiting, 20_500, 20_000)).toBe(
      'Waiting for run a279·4eec to finish verifying · 0 s',
    );
    // Not waiting for a verification: as before.
    expect(startCountdown({ phase: 'starting', runId: null, sealed: false }, 0)).toBe(
      'Waiting for the run to start',
    );
    expect(elapsedText(65_000)).toBe('1 min 05 s');
    expect(elapsedText(7 * 60_000 + 12_000)).toBe('7 min 12 s');
  });

  it('through App: the status is read while the run starts on an open stream', async () => {
    const reads: string[] = [];
    vi.stubGlobal('fetch', (url: string) => {
      reads.push(url);
      return Promise.resolve(
        new Response(JSON.stringify({ ...waiting, sealed: false }), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        }),
      );
    });
    const net = new FakeNet();
    const timers = new FakeTimers();
    const options = { url: 'u', token: 't', socket: net.factory, timers };
    const market = new MarketClient(options);
    const orders = new OrdersClient(options);
    market.start();
    orders.start();
    const [ms, os] = net.sockets as [FakeSocket, FakeSocket];
    ms.open();
    ms.emit(welcome());
    os.open();
    os.emit(welcome());
    // The run is starting, its clock not running: t is the epoch.
    ms.emit({
      type: 'runStatus',
      k: '1',
      lagNs: '0',
      lateCount: '0',
      sealed: false,
      phase: 'starting',
      t: '0',
    });
    render(<App market={market} orders={orders} />);
    expect(
      await screen.findByText(/^Waiting for run a279·4eec to finish verifying · \d+ s$/),
    ).toBeTruthy();
    expect(reads.some((u) => u.endsWith('/api/v1/status'))).toBe(true);
    // b: no green market while there is none; orders has no session.
    expect(screen.getByText('market waiting', { selector: '[role="status"]' })).toBeTruthy();
    expect(screen.getByText('orders no session', { selector: '[role="status"]' })).toBeTruthy();
    // c: no 1970 clock.
    const clock = screen.getByRole('group', { name: 'clock' });
    expect(clock.textContent).not.toMatch(/1970/);
    expect(clock.textContent).toMatch(/^sim —/);
  });
});

describe('QA r8 c: no epoch clock', () => {
  it('a time before the run start is no time; the run start is', () => {
    const net = new FakeNet();
    const market = new MarketClient({
      url: 'u',
      token: 't',
      socket: net.factory,
      timers: new FakeTimers(),
    });
    market.start();
    const s = net.last();
    s.open();
    s.emit(welcome());
    const E = '1806048000000000000';
    s.emit({
      type: 'runStatus',
      k: '1',
      lagNs: '0',
      lateCount: '0',
      sealed: false,
      phase: 'starting',
      startT: E,
    });
    // A frame released at a small time (not the run's): still no real time.
    s.emit({ type: 'heartbeat', feedSeq: '1', releaseT: '1000' });
    render(<Clock store={market.store} />);
    expect(screen.getByRole('group', { name: 'clock' }).textContent).toMatch(/^sim —/);
    act(() => {
      s.emit({ type: 'heartbeat', feedSeq: '2', releaseT: E });
    });
    expect(screen.getByRole('group', { name: 'clock' }).textContent).toMatch(
      /^sim 2027-03-26 08:00:00\.000/,
    );
  });
});

describe('QA r8 b, QA 52 a: the header says what is really live', () => {
  it('market: live only while the run is', () => {
    expect(marketDisplay('open', 'live')).toBe('open');
    expect(marketDisplay('open', 'starting')).toBe('waiting');
    expect(marketDisplay('open', 'sealing')).toBe('waiting');
    expect(marketDisplay('reconnecting', 'starting')).toBe('reconnecting');
  });

  it('orders: live only with a session open; busy while retried; the operator keeps the stream', () => {
    expect(ordersDisplay('open', 7, 'open', false)).toBe('open');
    expect(ordersDisplay('open', 7, 'none', false)).toBe('idle');
    expect(ordersDisplay('open', 7, 'closed', false)).toBe('idle');
    expect(ordersDisplay('open', 7, 'opening', false)).toBe('opening');
    expect(ordersDisplay('open', 7, 'closed', true)).toBe('busy');
    expect(ordersDisplay('connecting', 7, 'closed', true)).toBe('busy');
    expect(ordersDisplay('disconnected', 7, 'closed', true)).toBe('disconnected');
    expect(ordersDisplay('open', null, 'none', false)).toBe('open');
  });

  it('waiting is neutral and busy is amber, in words', () => {
    const { container } = render(
      <>
        <StreamIndicator label="market" state="open" display="waiting" />
        <StreamIndicator label="orders" state="open" display="busy" />
      </>,
    );
    const [m, o] = [...container.querySelectorAll('[data-state]')] as HTMLElement[];
    expect(m?.dataset.state).toBe('waiting');
    expect(m?.textContent).toContain('market waiting');
    expect(o?.dataset.state).toBe('connecting');
    expect(o?.textContent).toContain('orders busy, retrying');
    cleanup();
    const sum = render(
      <StreamSummary
        streams={[
          ['market', 'waiting'],
          ['orders', 'idle'],
        ]}
      />,
    );
    expect((sum.container.firstElementChild as HTMLElement).dataset.state).toBe('waiting');
  });
});

describe('QA 52 b: IngressFull at the open is retried by itself', () => {
  it('the backoff grows, with jitter, under a cap', () => {
    expect(busyRetryMs(0, 0)).toBe(1_000);
    expect(busyRetryMs(0, 0.999)).toBeLessThan(2_000);
    expect(busyRetryMs(1, 0)).toBe(2_000);
    expect(busyRetryMs(10, 0)).toBe(BUSY_RETRY_CAP_MS / 2);
    expect(busyRetryMs(10, 0.999)).toBeLessThanOrEqual(BUSY_RETRY_CAP_MS);
  });

  function refusedOnce() {
    const net = new FakeNet();
    const timers = new FakeTimers();
    const orders = new OrdersClient({ url: 'u', token: 't', socket: net.factory, timers });
    orders.start();
    const s = net.last();
    s.open();
    s.emit(welcome());
    expect(orders.openSession('on')).toBe(true);
    const id = opens(s).at(-1)?.id;
    s.emit({ type: 'error', reason: 'IngressFull:hub', id });
    /** The refusal reset the socket: the next one connects and is welcomed. */
    const reconnect = (): FakeSocket => {
      timers.advance(0);
      const next = net.last();
      next.open();
      next.emit(welcome());
      return next;
    };
    return { net, timers, orders, reconnect };
  }

  it('opens again after the backoff, on the new socket, with the same COD', () => {
    const { timers, orders, reconnect } = refusedOnce();
    expect(orders.busyRetrying()).toBe(true);
    expect(orders.busyRetryCount()).toBe(1);
    const s = reconnect();
    expect(opens(s)).toEqual([]);
    timers.advance(busyRetryMs(0, 0.5) - 1);
    expect(opens(s)).toEqual([]);
    timers.advance(1);
    expect(opens(s).map((m) => m.cod)).toEqual(['on']);
    // Opened: the count starts afresh.
    s.emit({
      type: 'sessionInfo',
      session: 3,
      account: 7,
      cod: 'on',
      cashDecimals: 6,
      xyzQuantum: '0.001',
    });
    expect(orders.account.sessionState()).toBe('open');
    expect(orders.busyRetryCount()).toBe(0);
    expect(orders.busyRetrying()).toBe(false);
  });

  it('a refusal again waits longer; after the last retry it is left to Retry', () => {
    const { timers, orders, reconnect } = refusedOnce();
    for (let n = 1; n < BUSY_RETRIES; n += 1) {
      const s = reconnect();
      timers.advance(busyRetryMs(n - 1, 0.5));
      const open = opens(s).at(-1);
      expect(open).toBeDefined();
      s.emit({ type: 'error', reason: 'IngressFull:hub', id: open?.id });
      expect(orders.busyRetryCount()).toBe(n + 1);
    }
    const s = reconnect();
    timers.advance(busyRetryMs(BUSY_RETRIES - 1, 0.5));
    const last = opens(s).at(-1);
    s.emit({ type: 'error', reason: 'IngressFull:hub', id: last?.id });
    // Out of automatic retries: the old 30 s wait, then Retry.
    expect(orders.busyRetrying()).toBe(false);
    const s2 = reconnect();
    timers.advance(BUSY_BACKOFF_MS);
    expect(opens(s2)).toEqual([]);
    expect(orders.retryOpenNow()).toBe(true);
    expect(opens(s2).length).toBe(1);
  });

  it('an account the venue does not have yet: opened by itself a moment later', () => {
    const { net, timers, orders, reconnect } = refusedOnce();
    const s = reconnect();
    timers.advance(busyRetryMs(0, 0.5));
    s.emit({ type: 'error', reason: 'UnknownAccount', id: opens(s).at(-1)?.id });
    expect(orders.busyRetrying()).toBe(true);
    const next = reconnect();
    expect(net.last()).toBe(next);
    timers.advance(busyRetryMs(1, 0.5));
    expect(opens(next).map((m) => m.cod)).toEqual(['on']);
  });

  it('SessionLimit is not retried by itself', () => {
    const net = new FakeNet();
    const timers = new FakeTimers();
    const orders = new OrdersClient({ url: 'u', token: 't', socket: net.factory, timers });
    orders.start();
    net.last().open();
    net.last().emit(welcome());
    orders.openSession('off');
    net.last().emit({ type: 'error', reason: 'SessionLimit', id: opens(net.last()).at(-1)?.id });
    expect(orders.busyRetrying()).toBe(false);
  });

  const perp = {
    id: 42,
    symbol: 'XYZ-PERP',
    kind: 'Perpetual',
    underlying: 'XYZ',
    quote: 'USDC',
    tick: publishedFromWire('0.5'),
    lot: publishedFromWire('0.01'),
    contractSize: publishedFromWire('1'),
    minQty: 1n,
    maxQty: 1000n,
    expiry: 0n,
    strike: publishedFromWire('0'),
    putCall: 'None',
    status: 'Active',
  } as unknown as Instrument;

  it('the ticket says it retries, with Retry now as the manual fallback; the header says busy', () => {
    const { net, timers, orders, reconnect } = refusedOnce();
    const s = reconnect();
    const market = new MarketClient({ url: 'u', token: 't', socket: net.factory, timers });
    render(
      <>
        <TicketPanel orders={orders} instrument={perp} />
        <TopBar
          market={market}
          orders={orders}
          selected={null}
          onSelect={() => undefined}
          phase="live"
        />
      </>,
    );
    const busy = screen.getByRole('status', { name: 'session busy' });
    expect(busy.parentElement?.textContent).toMatch(/Retrying in 2 s \(attempt 1 of 6\)\./);
    expect(screen.getByText('orders busy, retrying', { selector: '[role="status"]' })).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Retry now' }));
    expect(opens(s).length).toBe(1);
    expect(orders.busyRetrying()).toBe(false);
    act(() => {
      timers.advance(60_000);
    });
    // The manual retry replaced the automatic one: no second open.
    expect(opens(s).length).toBe(1);
  });
});
