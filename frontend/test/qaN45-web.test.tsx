// @vitest-environment jsdom
// QA N45 (live 1.2.27): after a run change the order session was not always
// reopened: a reconnect while the old run seals is welcomed into that run
// once more, which dropped the wish to reopen it. One test for each order
// of events at a run change, the notices, and the sequences recorded in
// production.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import { NoSessionNotice } from '../src/ui/NoSession';
import { RunChangeNotice } from '../src/ui/RunStates';
import { FakeNet, FakeTimers, type FakeSocket } from './fake';

afterEach(cleanup);

const read = (p: string) => readFileSync(join(process.cwd(), p), 'utf8');

const A = 'aaaa1111-0000';
const B = 'bbbb2222-0000';
const C = 'cccc3333-0000';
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
const sessionInfo = (session = 3, cod = 'on') => ({
  type: 'sessionInfo',
  session,
  account: 7,
  cod,
  cashDecimals: 6,
  xyzQuantum: '0.001',
});
const sessionClosed = (closeReason: string, session = 3) => ({
  type: 'sessionClosed',
  acctSeq: '1',
  seq: '120',
  index: 0,
  t: '1806048000000000000',
  session,
  replayed: false,
  closeReason,
  cancelled: 0,
});
const snapshot = {
  type: 'accountSnapshot',
  id: 1,
  seq: '50',
  t: '1806048000000000000',
  orders: [],
  positions: [{ instrument: 42, lots: '3' }],
  collateral: null,
  liquidation: null,
};
const runStatus = (phase: string) => ({
  type: 'runStatus',
  k: '1',
  lagNs: '0',
  lateCount: '0',
  sealed: false,
  phase,
});
const runEnded = { type: 'runEnded', feedSeq: '9' };
const sealing = { type: 'error', id: null, reason: 'RunEnded:sealing' };

interface Open {
  readonly id: number;
  readonly cod: string;
  readonly takeover?: boolean;
}
const opens = (s: FakeSocket): Open[] =>
  (s.sent as ({ type: string } & Open)[]).filter((m) => m.type === 'openSession');

/** An orders client with its session open in run A; nothing of the app is mounted. */
function trading(cod: 'on' | 'off' = 'on') {
  const net = new FakeNet();
  const timers = new FakeTimers();
  const orders = new OrdersClient({ url: 'u', token: 't', socket: net.factory, timers });
  orders.start();
  /** The next socket the client opens, however long it waits; not opened yet. */
  const dial = (): FakeSocket => {
    const n = net.sockets.length;
    for (let i = 0; i < 2000 && net.sockets.length === n; i++) timers.advance(100);
    expect(net.sockets.length).toBe(n + 1);
    return net.last();
  };
  /** The next socket, welcomed into `run`. */
  const connect = (run: string): FakeSocket => {
    const s = dial();
    s.open();
    s.emit(welcome(run));
    return s;
  };
  const first = net.last();
  first.open();
  first.emit(welcome(A));
  first.emit(snapshot);
  expect(orders.openSession(cod)).toBe(true);
  first.emit(sessionInfo(3, cod));
  expect(opens(first)).toHaveLength(1);
  /** The run ends as the gateway ends it: `runEnded`, then the close. */
  const end = () => {
    first.emit(runEnded);
    first.drop();
  };
  /** Step the clock until the client asks for a session on `s`, or `ms` go by. */
  const wait = (s: FakeSocket, ms = 31_000) => {
    for (let t = 0; t < ms && opens(s).length === 0; t += 100) timers.advance(100);
  };
  const refuse = (s: FakeSocket, reason: string) => {
    s.emit({ type: 'error', id: opens(s).at(-1)?.id, reason });
  };
  return { net, timers, orders, first, dial, connect, end, wait, refuse };
}
type Rig = ReturnType<typeof trading>;

/** Run B is live: the session opens on `s`, once, and never as a takeover. */
function reopens(r: Rig, s: FakeSocket, cod = 'on') {
  r.orders.runLive(B);
  expect(opens(s)).toHaveLength(1);
  expect(opens(s)[0]).toMatchObject({ cod });
  s.emit(sessionInfo(4, cod));
  expect(r.orders.account.sessionState()).toBe('open');
  expect(r.orders.resumePending()).toBe(false);
  r.orders.runLive(B);
  expect(opens(s)).toHaveLength(1);
  for (const x of r.net.sockets) for (const o of opens(x)) expect(o.takeover).not.toBe(true);
}

describe('N45: the order session goes on into the next run, whatever the order of events', () => {
  it('runEnded, the close, the new run', () => {
    const r = trading('off');
    r.end();
    reopens(r, r.connect(B), 'off');
  });

  it('a reconnect welcomed into the old run while it seals (the cause)', () => {
    const r = trading();
    r.end();
    for (let i = 0; i < 3; i++) {
      const old = r.connect(A);
      // Not in the old run, even if the app still has it live.
      r.orders.runLive(A);
      expect(opens(old)).toHaveLength(0);
      old.emit(sealing);
      old.drop();
    }
    reopens(r, r.connect(B));
  });

  it('a reconnect welcomed into the old run, dropped before it says that it seals', () => {
    const r = trading();
    r.end();
    r.connect(A).drop();
    reopens(r, r.connect(B));
  });

  it('the socket lost with no runEnded', () => {
    const r = trading();
    r.first.drop();
    reopens(r, r.connect(B));
  });

  it('the socket lost inside the run, back in it, and then the run ends', () => {
    const r = trading();
    r.first.drop();
    const again = r.connect(A);
    r.orders.runLive(A);
    // ADR 0015: nothing reopens by itself inside a run.
    expect(opens(again)).toHaveLength(0);
    again.emit(runEnded);
    again.drop();
    reopens(r, r.connect(B));
  });

  it('the venue closes the session before the run ends', () => {
    const r = trading();
    r.first.emit(sessionClosed('sessionLost'));
    r.end();
    r.connect(A).drop();
    reopens(r, r.connect(B));
  });

  it('refused connections (502) while serve restarts', () => {
    const r = trading();
    r.end();
    for (let i = 0; i < 6; i++) r.dial().drop();
    reopens(r, r.connect(B));
  });

  it('welcomed while the new run starts: opened when it is live, not before', () => {
    const r = trading();
    r.end();
    const s = r.connect(B);
    s.emit(runStatus('starting'));
    r.timers.advance(5000);
    expect(opens(s)).toHaveLength(0);
    reopens(r, s);
  });

  it('the app saw the new run live before this stream did', () => {
    const r = trading();
    r.end();
    r.orders.runLive(B);
    reopens(r, r.connect(B));
  });

  it('the market stream announces the new run while this one is still in the old', () => {
    const r = trading();
    r.orders.newRun(B);
    r.connect(A).drop();
    reopens(r, r.connect(B));
  });

  it('SessionLimit: the last connection still holds the slot, so it tries again', () => {
    const r = trading();
    r.end();
    let s = r.connect(B);
    r.orders.runLive(B);
    for (let i = 0; i < 3; i++) {
      expect(opens(s)).toHaveLength(1);
      r.refuse(s, 'SessionLimit');
      expect(r.orders.busyRetrying()).toBe(true);
      s = r.connect(B);
      r.wait(s);
    }
    reopens(r, s);
  });

  it('SessionLimit to the end: another tab holds it, so it stops and never takes over', () => {
    const r = trading();
    r.end();
    let s = r.connect(B);
    r.orders.runLive(B);
    let tries = 0;
    while (opens(s).length > 0 && tries < 20) {
      tries += 1;
      r.refuse(s, 'SessionLimit');
      s = r.connect(B);
      r.wait(s);
    }
    expect(tries).toBe(7);
    expect(r.orders.resumePending()).toBe(false);
    for (const x of r.net.sockets) for (const o of opens(x)) expect(o.takeover).not.toBe(true);
  });

  it.each(['IngressFull', 'Timeout'])('refused for a passing reason (%s): tried again', (why) => {
    const r = trading();
    r.end();
    let s = r.connect(B);
    r.orders.runLive(B);
    // More than the automatic retries of an open the user asked for.
    for (let i = 0; i < 9; i++) {
      expect(opens(s)).toHaveLength(1);
      r.refuse(s, why);
      s = r.connect(B);
      r.wait(s);
    }
    reopens(r, s);
  });

  it('refused because this run seals too: it goes on into the run after', () => {
    const r = trading();
    r.end();
    const s = r.connect(B);
    r.orders.runLive(B);
    r.refuse(s, 'RunEnded:sealing');
    s.drop();
    const c = r.connect(C);
    r.orders.runLive(C);
    expect(opens(c)).toHaveLength(1);
  });

  it('the socket lost with the open unanswered', () => {
    const r = trading();
    r.end();
    const s = r.connect(B);
    r.orders.runLive(B);
    expect(opens(s)).toHaveLength(1);
    s.drop();
    reopens(r, r.connect(B));
  });

  it("the user's own open unanswered when the run ends", () => {
    const r = trading();
    r.first.drop();
    const again = r.connect(A);
    expect(r.orders.openSession('off')).toBe(true);
    again.emit(runEnded);
    again.drop();
    reopens(r, r.connect(B), 'off');
  });

  describe('N86: Connect while the run seals', () => {
    const until = (net: FakeNet, timers: FakeTimers) => {
      const n = net.sockets.length;
      for (let i = 0; i < 2000 && net.sockets.length === n; i++) timers.advance(100);
      expect(net.sockets.length).toBe(n + 1);
      return net.last();
    };
    const joining = (reason: string) => {
      const net = new FakeNet();
      const timers = new FakeTimers();
      const orders = new OrdersClient({ url: 'u', token: 't', socket: net.factory, timers });
      orders.openSessionOnWelcome('off');
      orders.start();
      const next = (run: string) => {
        const s = until(net, timers);
        s.open();
        s.emit(welcome(run));
        return s;
      };
      const first = net.last();
      first.open();
      first.emit({ type: 'error', reason });
      return { orders, next };
    };
    it('refused before any welcome: the first live run opens it, with its choice', () => {
      const { orders, next } = joining('RunEnded:sealing');
      const s = next(B);
      expect(orders.account.runEnded()).toBe(false);
      expect(opens(s)).toHaveLength(0);
      orders.runLive(B);
      expect(opens(s)).toMatchObject([{ cod: 'off' }]);
    });
    it('welcomed into the run that seals and refused again: not opened there, but in the next', () => {
      const { orders, next } = joining('RunEnded:sealing');
      const old = next(A);
      orders.runLive(A);
      expect(opens(old)).toHaveLength(1);
      old.emit({ type: 'error', id: opens(old)[0]?.id, reason: 'RunEnded:sealing' });
      const again = next(A);
      orders.runLive(A);
      expect(opens(again)).toHaveLength(0);
      again.emit(runEnded);
      again.drop();
      const s = next(B);
      orders.runLive(B);
      expect(opens(s)).toHaveLength(1);
    });
    it('another refusal carries nothing over', () => {
      const { orders, next } = joining('IngressFull:hub');
      const s = next(B);
      orders.runLive(B);
      expect(opens(s)).toHaveLength(0);
      // By hand it opens.
      expect(orders.openSession('on')).toBe(true);
    });
    it('the market stream refused before its first welcome is not ended in the next run', () => {
      const net = new FakeNet();
      const timers = new FakeTimers();
      const market = new MarketClient({ url: 'u', token: 't', socket: net.factory, timers });
      market.start();
      net.last().open();
      net.last().emit({ type: 'error', reason: 'RunEnded:sealing' });
      expect(market.store.runEnded()).toBe(true);
      const s = until(net, timers);
      s.open();
      s.emit(welcome(B));
      expect(market.store.runEnded()).toBe(false);
    });
  });

  it('a final refusal ends it', () => {
    const r = trading();
    r.end();
    const s = r.connect(B);
    r.orders.runLive(B);
    r.refuse(s, 'NotAuthorized');
    const again = r.connect(B);
    r.timers.advance(120_000);
    expect(opens(again)).toHaveLength(0);
    expect(r.orders.resumePending()).toBe(false);
  });

  it('a hidden tab, its timers a minute late', () => {
    const r = trading();
    r.end();
    r.timers.advance(60_000);
    const old = r.net.last();
    old.open();
    old.emit(welcome(A));
    old.emit(sealing);
    old.drop();
    r.timers.advance(60_000);
    const s = r.net.last();
    expect(s).not.toBe(old);
    s.open();
    s.emit(welcome(B));
    reopens(r, s);
  });

  it('no view drives it: the runStatus of its own stream is enough', () => {
    const r = trading();
    r.end();
    const s = r.connect(B);
    s.emit(runStatus('starting'));
    expect(opens(s)).toHaveLength(0);
    s.emit(runStatus('live'));
    expect(opens(s)).toHaveLength(1);
  });

  it('several runs in a row', () => {
    const r = trading();
    r.end();
    const s = r.connect(B);
    reopens(r, s);
    s.emit(runEnded);
    s.drop();
    const old = r.connect(B);
    old.emit(sealing);
    old.drop();
    const c = r.connect(C);
    r.orders.runLive(C);
    expect(opens(c)).toHaveLength(1);
  });

  it('closed by the user: not reopened', () => {
    const r = trading();
    r.orders.closeSession();
    r.first.emit(sessionClosed('logout'));
    r.end();
    r.connect(A).drop();
    const s = r.connect(B);
    r.orders.runLive(B);
    r.timers.advance(120_000);
    expect(opens(s)).toHaveLength(0);
  });

  it('taken over by another tab: not reopened', () => {
    const r = trading();
    r.first.emit(sessionClosed('takenOver'));
    r.end();
    r.connect(A).drop();
    const s = r.connect(B);
    r.orders.runLive(B);
    r.timers.advance(120_000);
    expect(opens(s)).toHaveLength(0);
    expect(r.orders.takenOver()).toBe(true);
  });
});

describe('N45: the run change notice', () => {
  const notice = () => screen.queryByRole('status', { name: 'run changed' });

  it('survives the old run welcomed again while it seals', () => {
    const r = trading();
    render(<RunChangeNotice orders={r.orders} />);
    act(() => {
      r.end();
      const old = r.connect(A);
      old.emit(sealing);
      old.drop();
      reopens(r, r.connect(B));
    });
    expect(notice()?.textContent).toContain('1 position');
  });

  it('a run this stream never reached: one change, with what was held', () => {
    const r = trading();
    act(() => {
      r.orders.newRun(B);
      r.connect(C);
    });
    expect(r.orders.runChange()).toMatchObject({ from: A, to: C, held: { positions: 1 } });
  });

  it('dismissed before this stream is welcomed: it does not come back', () => {
    const r = trading();
    act(() => {
      r.orders.newRun(B);
      r.orders.dismissRunChange();
      r.connect(B);
    });
    expect(r.orders.runChange()).toBeNull();
  });
});

describe('N45: a view without the ticket says that there is no order session', () => {
  const shown = () => screen.queryByRole('status', { name: 'no order session' });
  const none = () => {
    const r = trading();
    act(() => {
      r.orders.closeSession();
      r.first.emit(sessionClosed('logout'));
    });
    return r;
  };

  it('with the button that opens it', () => {
    const r = none();
    render(<NoSessionNotice orders={r.orders} phase="live" ticket={false} />);
    expect(shown()?.textContent).toBe('No order session: you cannot trade');
    act(() => {
      fireEvent.click(screen.getByRole('button', { name: 'Open order session' }));
    });
    expect(shown()).toBeNull();
    act(() => {
      r.connect(A).emit(sessionInfo(5));
    });
    expect(shown()).toBeNull();
    expect(r.orders.account.sessionState()).toBe('open');
  });

  it('not over the ticket, with the session open, nor before the run is live', () => {
    const r = none();
    const { rerender } = render(<NoSessionNotice orders={r.orders} phase="live" ticket />);
    expect(shown()).toBeNull();
    rerender(<NoSessionNotice orders={r.orders} phase="starting" ticket={false} />);
    expect(shown()).toBeNull();
    cleanup();
    render(<NoSessionNotice orders={trading().orders} phase="live" ticket={false} />);
    expect(shown()).toBeNull();
  });

  it('taken over: says so, and the button opens it here', () => {
    const r = trading();
    act(() => {
      r.first.emit(sessionClosed('takenOver'));
    });
    render(<NoSessionNotice orders={r.orders} phase="live" ticket={false} />);
    expect(document.body.textContent).toContain('taken over by another tab or device');
    expect(screen.getByRole('button', { name: 'Reopen order session' })).toBeTruthy();
  });

  it('SessionLimit: offers the takeover', () => {
    const r = none();
    render(<NoSessionNotice orders={r.orders} phase="live" ticket={false} />);
    act(() => {
      r.orders.openSession('on');
      const s = r.connect(A);
      r.refuse(s, 'SessionLimit');
      r.connect(A);
    });
    expect(screen.getByRole('button', { name: 'Take over session' })).toBeTruthy();
  });

  it('the app mounts it in every view', () => {
    expect(read('src/ui/App.tsx')).toMatch(/<NoSessionNotice\s/);
  });
});

/**
 * Both streams of a tab at a run change, as production showed them (QA N45,
 * live 1.2.27): the market and the orders stream each redial on their own,
 * and either may still reach the old serve about 0.6 s after `runEnded`.
 */
function tab() {
  const net = new FakeNet();
  const timers = new FakeTimers();
  const options = { token: 't', socket: net.factory, timers };
  const market = new MarketClient({ ...options, url: 'market' });
  const orders = new OrdersClient({ ...options, url: 'orders' });
  market.onNewRun((runId) => {
    orders.newRun(runId);
  });
  market.start();
  orders.start();
  const dealt = new Set<FakeSocket>();
  /** The next socket of that stream, however long it waits. */
  const dial = (stream: 'market' | 'orders'): FakeSocket => {
    const next = () => net.sockets.find((s) => s.url === stream && !s.closed && !dealt.has(s));
    for (let i = 0; i < 5000 && next() === undefined; i++) timers.advance(20);
    const s = next();
    if (s === undefined) throw new Error('no ' + stream + ' socket');
    dealt.add(s);
    return s;
  };
  const hello = (s: FakeSocket, run: string) => {
    s.open();
    s.emit(welcome(run));
  };
  const both = [dial('market'), dial('orders')] as const;
  for (const s of both) {
    hello(s, A);
    s.emit(runStatus('live'));
  }
  both[1].emit(snapshot);
  expect(orders.openSession('on')).toBe(true);
  both[1].emit(sessionInfo());
  for (const s of both) {
    s.emit(runEnded);
    s.drop();
  }
  return {
    orders,
    /** Reaches the old serve: its welcome, its phases and its refusal. */
    old: (stream: 'market' | 'orders', phases = ['sealing']) => {
      const s = dial(stream);
      hello(s, A);
      for (const p of phases) s.emit({ ...runStatus(p), sealed: true });
      s.emit(sealing);
      s.drop();
    },
    /** Opens and closes with no hello: the 502 while serve restarts. */
    refused: (stream: 'market' | 'orders') => {
      dial(stream).drop();
    },
    /** Reaches the new run, live. */
    fresh: (stream: 'market' | 'orders', phases = ['live']) => {
      const s = dial(stream);
      hello(s, B);
      for (const p of phases) s.emit(runStatus(p));
      // As App does when the market stream sees its run live.
      if (stream === 'market' && phases.includes('live')) orders.runLive(B);
    },
    /** The sessions asked for since the run ended. */
    asked: () => net.sockets.filter((s) => !both.includes(s)).flatMap(opens),
  };
}

describe('N45: the sequences recorded in production', () => {
  const reopened = (t: ReturnType<typeof tab>) => {
    expect(t.asked()).toHaveLength(1);
    expect(t.asked()[0]).toMatchObject({ cod: 'on' });
    expect(t.asked()[0]?.takeover).not.toBe(true);
  };

  it('failed: the orders stream welcomed into the old run, then refused, then the new run', () => {
    const t = tab();
    t.old('orders');
    t.refused('market');
    t.refused('orders');
    t.fresh('market');
    t.refused('orders');
    expect(t.asked()).toHaveLength(0);
    t.fresh('orders');
    reopened(t);
  });

  it('failed: both streams welcomed into the old run, sealing and then ended', () => {
    const t = tab();
    t.old('market', ['sealing', 'ended']);
    t.old('orders', ['sealing', 'ended']);
    expect(t.asked()).toHaveLength(0);
    t.fresh('market');
    t.fresh('orders');
    reopened(t);
  });

  it('failed: the orders stream in the old run, the market stream already in the new one', () => {
    const t = tab();
    t.old('orders');
    t.fresh('market', ['starting', 'live']);
    expect(t.asked()).toHaveLength(0);
    t.fresh('orders');
    reopened(t);
  });

  it('a reconnect inside a run that is still live reopens nothing by itself', () => {
    const r = trading();
    r.first.drop();
    const again = r.connect(A);
    again.emit(runStatus('live'));
    r.orders.runLive(A);
    r.timers.advance(120_000);
    expect(opens(again)).toHaveLength(0);
    expect(r.orders.account.sessionState()).not.toBe('open');
  });

  it('worked: only the market stream welcomed into the old run', () => {
    const t = tab();
    t.old('market');
    t.refused('orders');
    t.refused('market');
    t.fresh('market');
    t.fresh('orders');
    reopened(t);
  });
});
