// @vitest-environment jsdom
// N270: Cancel all with 300 orders of another session sent 300 cancels at
// once: the gateway takes 250 of an account and then 50 a second (ADR 0020),
// so 50 orders stayed open under "300 of 300 cancels sent".
import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import { AccountTabs } from '../src/ui/Trading';
import { Portfolio } from '../src/ui/Portfolio';
import { definition, FakeNet, FakeTimers } from './fake';

beforeEach(() => {
  vi.stubGlobal(
    'ResizeObserver',
    class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  );
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

const welcome = {
  type: 'welcome',
  protocol: 1,
  feed: 1,
  heartbeatMs: 0,
  account: 7,
  runId: 'r',
  cashDecimals: 6,
  xyzQuantum: '0.001',
};
const opened = {
  type: 'sessionInfo',
  session: 3,
  account: 7,
  cod: 'on',
  cashDecimals: 6,
  xyzQuantum: '0.001',
};

const order = (id: number | bigint, session: number, leaves = '1') => ({
  orderId: String(id),
  clOrdId: String(id),
  session,
  instrument: 42,
  side: 'buy',
  price: '2000',
  leaves,
  cumQty: '0',
  status: leaves === '0' ? 'cancelled' : 'new',
});

interface Sent {
  type: string;
  reqId: string;
  orderId: string;
}

/** An account with `n` orders of another session (2) and `own` of this one (3). */
function account(n: number, own = 0) {
  const net = new FakeNet();
  const timers = new FakeTimers();
  const options = { url: 'u', token: 't', socket: net.factory, timers };
  const market = new MarketClient(options);
  const orders = new OrdersClient(options);
  market.start();
  const ms = net.last();
  orders.start();
  let os = net.last();
  ms.open();
  ms.emit(welcome);
  ms.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
  os.open();
  os.emit(welcome);
  orders.openSession('on');
  os.emit(opened);
  os.emit({
    type: 'accountSnapshot',
    id: 1,
    seq: '0',
    t: '1',
    orders: [
      ...Array.from({ length: n }, (_, k) => order(1000 + k, 2)),
      ...Array.from({ length: own }, (_, k) => order(5000 + k, 3)),
    ],
    positions: [],
    collateral: null,
    liquidation: null,
  });
  let seq = 0;
  const ends = (id: string, cancelReason: string | null, session = 2) => {
    seq += 1;
    const common = { seq: String(seq), t: '1000', orderId: id, clOrdId: id, session };
    os.emit({
      ...common,
      type: 'orderDone',
      acctSeq: String(seq),
      index: 0,
      replayed: false,
      instrument: 42,
      side: 'buy',
      cumQty: '0',
      cumCash: '0',
      leaves: '0',
      status: cancelReason === null ? 'filled' : 'cancelled',
      terminal: cancelReason === null ? 'filled' : 'cancelled',
      cancelReason,
    });
    os.emit({ type: 'openOrder', ...order(0, session, '0'), ...common });
  };
  // The gateway's limit per account: 250 at once, 50 a second (20 ms each).
  let full = 0;
  let read = 0;
  const refused: string[] = [];
  /** Answer what was sent since the last call. */
  const answer = () => {
    for (; read < os.sent.length; read += 1) {
      const m = os.sent[read] as Sent;
      if (m.type !== 'cancelOrder' && m.type !== 'massCancel') continue;
      const now = timers.now();
      if (Math.max(full, now) - now > 249 * 20) {
        refused.push(m.reqId);
        os.emit({
          type: 'edgeReject',
          reason: 'RateLimited',
          refTemplate: 'cancelOrder',
          reqRef: m.reqId,
          clOrdId: '0',
          orderId: m.orderId,
          text: 'gateway order entry limit per account; retry after 20 ms',
        });
        continue;
      }
      full = Math.max(full, now) + 20;
      if (m.type === 'cancelOrder') ends(m.orderId, 'requested');
    }
  };
  /** Time goes on, with the gateway answering. */
  const run = (span: number) => {
    act(() => {
      answer();
      for (let t = 0; t < span; t += 100) {
        timers.advance(100);
        answer();
      }
    });
  };
  /** Use `n` of the account's allowance, as another program does. */
  const others = (k: number) => {
    full = Math.max(full, timers.now()) + k * 20;
  };
  const cancels = () =>
    (os.sent as Sent[]).filter((m) => m.type === 'cancelOrder').map((m) => m.orderId);
  /** A closed session is opened again on a new connection. */
  const reopen = () => {
    const before = os;
    orders.openSession('on');
    timers.advance(1_000);
    os = net.last();
    expect(os).not.toBe(before);
    read = 0;
    os.open();
    os.emit(welcome);
    os.emit({
      type: 'accountSnapshot',
      id: 2,
      seq: String(seq),
      t: '1',
      orders: orders.account.openOrders().map((o) => order(o.orderId, o.session)),
      positions: [],
      collateral: null,
      liquidation: null,
    });
    os.emit({ ...opened, session: 4 });
  };
  return {
    market,
    orders,
    emit: (m: object) => {
      os.emit(m);
    },
    sent: () => os.sent as Sent[],
    timers,
    run,
    ends,
    others,
    cancels,
    refused,
    reopen,
  };
}
type Account = ReturnType<typeof account>;

function portfolio(c: Account) {
  render(<Portfolio market={c.market} orders={c.orders} phase="live" onClose={() => undefined} />);
}
const press = (name: string | RegExp) => {
  fireEvent.click(screen.getByRole('button', { name }));
  fireEvent.click(
    within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Cancel all' }),
  );
};
/** The note on screen, and what a screen reader was told last. */
const note = () => document.querySelector('p[aria-hidden]')?.textContent ?? null;
const said = () =>
  screen
    .getAllByRole('status')
    // A row's own note is hidden from it while the Cancel all speaks.
    .filter((e) => e.querySelector('[aria-hidden]') === null)
    .map((e) => e.textContent)
    .filter((t) => /cancel/i.test(t));

describe("N270: Cancel all of another session's orders", () => {
  it('cancels all 300, under the limit of the gateway, and counts what is still open', () => {
    const c = account(300);
    portfolio(c);
    press('Cancel all 300');
    expect(c.cancels()).toHaveLength(200);
    expect(note()).toBe('0 of 300 cancelled, 300 still open');
    expect(said()).toEqual(['Cancelling 300 orders']);
    c.run(0);
    expect(note()).toBe('200 of 300 cancelled, 100 still open');
    // Announced once, not at each count, nor one per order.
    expect(said()).toEqual(['Cancelling 300 orders']);
    c.run(5_000);
    expect(c.orders.account.openOrders()).toHaveLength(0);
    expect(c.refused).toEqual([]);
    expect(new Set(c.cancels()).size).toBe(300);
    expect(c.cancels()).toHaveLength(300);
    expect(note()).toBe('300 of 300 cancelled, none still open');
    expect(said()).toEqual(['300 of 300 cancelled, none still open']);
    c.run(11_000);
    expect(note()).toBeNull();
  });

  it('leaves room for the orders of the user meanwhile', () => {
    const c = account(400);
    portfolio(c);
    press('Cancel all 400');
    c.others(40);
    for (let k = 0; k < 8; k += 1) {
      c.run(1_000);
      c.others(20);
    }
    expect(c.refused).toEqual([]);
    expect(c.orders.account.openOrders()).toHaveLength(0);
  });

  it("the account panel says the same, with this session's orders in one mass cancel", () => {
    const c = account(300, 2);
    render(<AccountTabs orders={c.orders} market={c.market.store} selected={42} />);
    fireEvent.click(screen.getByRole('tab', { name: /^Open orders/ }));
    press('Cancel all');
    c.run(0);
    expect(note()).toBe('199 of 302 cancelled, 103 still open');
    act(() => {
      c.ends('5000', 'massCancel', 3);
      c.ends('5001', 'massCancel', 3);
    });
    c.run(5_000);
    expect(c.sent().filter((m) => m.type === 'massCancel')).toHaveLength(1);
    expect(note()).toBe('302 of 302 cancelled, none still open');
  });

  it('an order filled meanwhile gets no cancel and is not counted as cancelled', () => {
    const c = account(300);
    portfolio(c);
    press('Cancel all 300');
    c.run(0);
    act(() => {
      c.ends('1299', null);
    });
    c.run(5_000);
    expect(c.cancels()).not.toContain('1299');
    expect(note()).toBe('299 of 300 cancelled, 1 filled, none still open');
  });

  it('stops when the order session closes, says so, and can be pressed again', () => {
    const c = account(300);
    portfolio(c);
    press('Cancel all 300');
    c.run(0);
    act(() => {
      c.orders.closeSession();
    });
    c.run(5_000);
    expect(c.cancels()).toHaveLength(200);
    expect(note()).toBe(
      'Cancel all stopped: the order session closed. 200 of 300 cancelled, 100 still open. ' +
        'Open the order session and press Cancel all again to cancel the rest.',
    );
    act(() => {
      c.emit({
        type: 'sessionClosed',
        acctSeq: '900',
        seq: '900',
        index: 0,
        t: '1000',
        session: 3,
        replayed: false,
        closeReason: 'requested',
        cancelled: 0,
      });
      c.reopen();
    });
    expect(c.orders.account.sessionState()).toBe('open');
    // Nothing goes on by itself in the new session.
    c.run(1_000);
    expect(c.cancels()).toHaveLength(0);
    expect(note()).toMatch(/still open\. Press Cancel all again to cancel the rest\.$/);
    press('Cancel all 100');
    c.run(5_000);
    expect(note()).toBe('100 of 100 cancelled, none still open');
  });

  it('stops when the run ends', () => {
    const c = account(300);
    portfolio(c);
    press('Cancel all 300');
    c.run(0);
    act(() => {
      c.emit({ type: 'runEnded', feedSeq: '9' });
    });
    c.run(5_000);
    expect(c.cancels()).toHaveLength(200);
    expect(note()).toMatch(/^Cancel all stopped: the run ended\. 200 of 300 cancelled, /);
  });

  it('pressed again meanwhile, no order gets a second cancel', () => {
    const c = account(300);
    portfolio(c);
    press('Cancel all 300');
    c.run(0);
    press('Cancel all 100');
    c.run(5_000);
    expect(c.cancels()).toHaveLength(300);
    expect(new Set(c.cancels()).size).toBe(300);
    expect(note()).toBe('300 of 300 cancelled, none still open');
  });

  it('a listener that throws in a burst loses no report, and is told again', () => {
    vi.useFakeTimers();
    try {
      const c = account(2);
      let fail = true;
      let told = 0;
      const listener = () => {
        if (fail) throw new Error('Maximum update depth exceeded');
        told += 1;
      };
      c.orders.subscribe(listener);
      c.orders.account.subscribe('events', listener);
      c.orders.account.subscribe('orders', listener);
      c.orders.cancelAll(c.orders.account.openOrders(), null);
      c.ends('1000', 'requested');
      c.ends('1001', 'requested');
      expect(c.orders.account.openOrders()).toEqual([]);
      expect(c.orders.cancelAllProgress()).toMatchObject({ open: 0, cancelled: 2 });
      fail = false;
      vi.runAllTimers();
      expect(told).toBeGreaterThan(0);
    } finally {
      vi.useRealTimers();
    }
  });

  it('the limit already used by another program: refused cancels go again, unlisted', () => {
    const c = account(300);
    portfolio(c);
    c.others(150);
    press('Cancel all 300');
    c.run(12_000);
    expect(c.refused.length).toBeGreaterThan(0);
    expect(c.orders.account.openOrders()).toHaveLength(0);
    expect(c.orders.account.rejectionList()).toEqual([]);
  });
});
