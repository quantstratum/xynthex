// @vitest-environment jsdom
// XM8-13 delta review: its probes, as tests. A Re-place cut by a drop is
// settled by the replay; pairs go whole and never rest as a lone leg; the
// Stop status matches (session, client id); the seal poll never forks.
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { Connection } from '../src/client/connection';
import { OrdersClient } from '../src/client/orders';
import type { StatusRead } from '../src/client/status';
import type { Instrument, MarketStore } from '../src/store/market';
import { publishedFromWire } from '../src/units';
import { LostTriggers } from '../src/ui/OpenTriggers';
import { restingText } from '../src/ui/StopTab';
import { TpSl } from '../src/ui/TpSl';
import { FakeNet, FakeTimers } from './fake';

afterEach(cleanup);

const instrument = {
  id: 42,
  symbol: 'XYZ-PERP',
  kind: 'Perpetual',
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
const marketAt = (mark: string, last: bigint | null = null, index: string | null = null) =>
  ({
    instrument: () => instrument,
    subscribe: () => () => undefined,
    version: () => 0,
    connectionState: () => 'open',
    trades: () => (last === null ? [] : [{ price: last }]),
    mark: () => publishedFromWire(mark),
    indexValue: () =>
      index === null ? null : { value: publishedFromWire(index), stale: false, eventT: 0n },
  }) as unknown as MarketStore;

function session() {
  const net = new FakeNet();
  const orders = new OrdersClient({
    url: 'u',
    token: 't',
    socket: net.factory,
    timers: new FakeTimers(),
  });
  orders.start();
  const s = net.last();
  s.open();
  s.emit({
    type: 'welcome',
    protocol: 1,
    feed: 1,
    heartbeatMs: 1000,
    account: 7,
    runId: 'r',
    cashDecimals: 6,
    xyzQuantum: '0.001',
  });
  orders.openSession('off');
  s.emit({
    type: 'sessionInfo',
    session: 3,
    account: 7,
    cod: 'off',
    cashDecimals: 6,
    xyzQuantum: '0.001',
  });
  return { orders, s };
}
const sent = (s: { sent: unknown[] }, type: string) =>
  (s.sent as { type: string }[]).filter((m) => m.type === type) as Record<string, unknown>[];

const row = {
  triggerId: '4',
  clOrdId: '77',
  session: 3,
  instrument: 42,
  side: 'sell',
  qty: '10',
  source: 'mark',
  op: 'atOrBelow',
  level: '2800',
  ordType: 'market',
  price: '0',
  tif: '',
  reduceOnly: true,
  oco: '0',
};
const base = (acctSeq: number, owner: number, replayed = false) => ({
  acctSeq: String(acctSeq),
  seq: String(100 + acctSeq),
  index: 0,
  t: '2',
  session: owner,
  replayed,
  reqRef: '0',
  reqSession: owner,
});
const snapshot = (seq: number, triggers: unknown[]) => ({
  type: 'accountSnapshot',
  id: 9,
  seq: String(seq),
  t: '1',
  orders: [],
  triggers,
  positions: [],
  collateral: null,
  liquidation: null,
});

const reopen = (s: ReturnType<typeof session>['s'], id: number) => {
  s.emit({
    type: 'sessionInfo',
    session: id,
    account: 7,
    cod: 'off',
    cashDecimals: 6,
    xyzQuantum: '0.001',
  });
};
const replayDone = (s: ReturnType<typeof session>['s']) => {
  s.emit({ type: 'replayComplete', through: '50', latest: '50' });
};
const rePlace = () => screen.getByRole('button', { name: 'Re-place' });

describe('a Re-place cut by a session drop', () => {
  it('the replayed accept settles it: listed once, and the next Re-place sends it once', () => {
    const { orders, s } = session();
    render(<LostTriggers orders={orders} market={marketAt('3000')} />);
    act(() => {
      s.emit(snapshot(10, [row]));
      s.emit({ type: 'triggerCancelled', ...base(1, 3), triggerId: '4', reason: 'sessionClosed' });
      reopen(s, 5);
    });
    fireEvent.click(rePlace());
    const first = sent(s, 'placeTrigger');
    expect(first).toHaveLength(1);
    act(() => {
      orders.account.closed();
    });
    // Held out of Re-place until the replay says.
    expect(orders.account.lostTriggers().map((l) => l.unsettled)).toEqual([true]);
    act(() => {
      reopen(s, 6);
    });
    expect((rePlace() as HTMLButtonElement).disabled).toBe(true);
    act(() => {
      s.emit({
        type: 'triggerAccepted',
        ...base(2, 5, true),
        ...row,
        session: 5,
        triggerId: '40',
        clOrdId: first[0]?.['clOrdId'],
        reqRef: first[0]?.['reqId'],
      });
      s.emit({
        type: 'triggerCancelled',
        ...base(3, 5, true),
        triggerId: '40',
        reason: 'sessionClosed',
      });
      replayDone(s);
    });
    const lost = orders.account.lostTriggers();
    expect(lost.map((l) => l.triggerId)).toEqual([40n]);
    fireEvent.click(rePlace());
    expect(sent(s, 'placeTrigger').slice(first.length)).toHaveLength(1);
  });

  it('a replay without its answer: the venue never had it, so it is offered again', () => {
    const { orders, s } = session();
    render(<LostTriggers orders={orders} market={marketAt('3000')} />);
    act(() => {
      s.emit(snapshot(10, [row]));
      s.emit({ type: 'triggerCancelled', ...base(1, 3), triggerId: '4', reason: 'sessionClosed' });
      reopen(s, 5);
    });
    fireEvent.click(rePlace());
    act(() => {
      orders.account.closed();
      reopen(s, 6);
    });
    expect((rePlace() as HTMLButtonElement).disabled).toBe(true);
    act(() => {
      replayDone(s);
    });
    expect(orders.account.lostTriggers().map((l) => [l.triggerId, l.unsettled])).toEqual([
      [4n, false],
    ]);
    expect((rePlace() as HTMLButtonElement).disabled).toBe(false);
  });
});

describe('a pair placed again comes back half accepted', () => {
  it('the accepted leg is cancelled and the pair is offered again whole', () => {
    const { orders, s } = session();
    render(<LostTriggers orders={orders} market={marketAt('1500')} />);
    const leg = (id: string, cl: string, op: string, level: string) => ({
      ...row,
      triggerId: id,
      clOrdId: cl,
      op,
      level,
      oco: '1',
    });
    act(() => {
      s.emit(
        snapshot(10, [leg('4', '1', 'atOrAbove', '3200'), leg('5', '2', 'atOrBelow', '2800')]),
      );
      s.emit({ type: 'triggerCancelled', ...base(1, 3), triggerId: '4', reason: 'sessionClosed' });
      s.emit({ type: 'triggerCancelled', ...base(2, 3), triggerId: '5', reason: 'sessionClosed' });
      reopen(s, 5);
    });
    fireEvent.click(rePlace());
    const a = sent(s, 'placeTrigger');
    expect(a).toHaveLength(2);
    act(() => {
      s.emit({
        type: 'triggerAccepted',
        ...base(3, 5),
        ...row,
        session: 5,
        triggerId: '41',
        clOrdId: a[1]?.['clOrdId'],
        oco: a[1]?.['oco'],
        op: 'atOrBelow',
        level: '2800',
        reqRef: a[1]?.['reqId'],
      });
      s.emit({
        type: 'triggerRejected',
        ...base(4, 5),
        clOrdId: a[0]?.['clOrdId'],
        reason: 'session',
        reqRef: a[0]?.['reqId'],
      });
    });
    // No lone leg rests: the accepted one is cancelled.
    expect(sent(s, 'cancelTrigger').map((m) => m['clOrdId'])).toEqual([a[1]?.['clOrdId']]);
    const lost = orders.account.lostTriggers();
    expect(lost.map((l) => l.triggerId)).toEqual([4n, 5n]);
    expect(lost.every((l) => !l.sending && l.failed !== null)).toBe(true);
    // Held until the venue reports the accepted leg cancelled.
    expect((rePlace() as HTMLButtonElement).disabled).toBe(true);
    act(() => {
      s.emit({ type: 'triggerCancelled', ...base(5, 5), triggerId: '41', reason: 'requested' });
    });
    fireEvent.click(rePlace());
    const b = sent(s, 'placeTrigger').slice(a.length);
    expect(b.map((m) => m['level'])).toEqual(['3200', '2800']);
    expect(b[0]?.['oco']).not.toBe('0');
    expect(b[1]?.['oco']).toBe(b[0]?.['oco']);
  });

  it('one leg still waiting: the pair is not placeable', () => {
    const { orders, s } = session();
    render(<LostTriggers orders={orders} market={marketAt('1500')} />);
    const leg = (id: string, cl: string, op: string, level: string) => ({
      ...row,
      triggerId: id,
      clOrdId: cl,
      op,
      level,
      oco: '1',
    });
    act(() => {
      s.emit(
        snapshot(10, [leg('4', '1', 'atOrAbove', '3200'), leg('5', '2', 'atOrBelow', '2800')]),
      );
      s.emit({ type: 'triggerCancelled', ...base(1, 3), triggerId: '4', reason: 'sessionClosed' });
      s.emit({ type: 'triggerCancelled', ...base(2, 3), triggerId: '5', reason: 'sessionClosed' });
      reopen(s, 5);
    });
    fireEvent.click(rePlace());
    const a = sent(s, 'placeTrigger');
    act(() => {
      s.emit({
        type: 'triggerRejected',
        ...base(3, 5),
        clOrdId: a[0]?.['clOrdId'],
        reason: 'session',
        reqRef: a[0]?.['reqId'],
      });
    });
    expect((rePlace() as HTMLButtonElement).disabled).toBe(true);
  });
});

describe('a gateway error on a placement again', () => {
  it('clears "sending" and shows the error', () => {
    const { orders, s } = session();
    render(<LostTriggers orders={orders} market={marketAt('3000')} />);
    act(() => {
      s.emit(snapshot(10, [row]));
      s.emit({ type: 'triggerCancelled', ...base(1, 3), triggerId: '4', reason: 'sessionClosed' });
    });
    fireEvent.click(rePlace());
    const [m] = sent(s, 'placeTrigger');
    act(() => {
      s.emit({
        type: 'error',
        reason: 'IngressFull:hub',
        id: JSON.parse(String(m?.['reqId'])) as number,
      });
    });
    const [l] = orders.account.lostTriggers();
    expect(l?.sending).toBe(false);
    expect(l?.failed).toBe('IngressFull:hub');
    expect(orders.pending('placeTrigger')).toBe(false);
  });
});

describe('the Stop status matches session and client id', () => {
  it("another session's client id 1 does not make this one resting", () => {
    const { orders, s } = session();
    act(() => {
      s.emit(snapshot(10, []));
      s.emit({ type: 'triggerAccepted', ...base(1, 3), ...row, triggerId: '10', clOrdId: '1' });
      s.emit({ type: 'triggerCancelled', ...base(2, 3), triggerId: '10', reason: 'requested' });
      s.emit({
        type: 'triggerAccepted',
        ...base(3, 9),
        ...row,
        session: 9,
        triggerId: '11',
        clOrdId: '1',
      });
    });
    expect(restingText(orders, 1n, 3)).toMatch(/cancelled/);
    expect(restingText(orders, 2n, 3)).toBe('Trigger no longer open');
  });

  it('N165: a fired trigger whose order is refused says so, and why', () => {
    const { orders, s } = session();
    const refused = (acctSeq: number, owner: number) => ({
      type: 'orderRejected',
      ...base(acctSeq, owner),
      orderId: '0',
      clOrdId: '1',
      instrument: 42,
      side: 'sell',
      cumQty: '0',
      cumCash: '0',
      leaves: '0',
      status: 'rejected',
      reason: 'BookRefused',
      subCode: 0,
      text: 'InsufficientLiquidity',
    });
    act(() => {
      s.emit(snapshot(10, []));
      s.emit({ type: 'triggerAccepted', ...base(1, 3), ...row, triggerId: '10', clOrdId: '1' });
      s.emit({ type: 'triggerFired', ...base(2, 3), triggerId: '10', clOrdId: '1', qty: '10' });
      s.emit(refused(3, 9));
    });
    // Another session's order 1 is not its child.
    expect(restingText(orders, 1n, 3)).toBe('The trigger fired: its child order was sent');
    act(() => {
      s.emit(refused(4, 3));
    });
    expect(restingText(orders, 1n, 3)).toMatch(
      /^The trigger fired; its order was rejected: not enough resting liquidity/,
    );
  });
});

describe('the seal poll', () => {
  const run = async (hang: boolean) => {
    const net = new FakeNet();
    const timers = new FakeTimers();
    let reads = 0;
    const held: ((r: StatusRead) => void)[] = [];
    const c = new Connection(
      {
        url: 'u',
        token: 't',
        socket: net.factory,
        timers,
        readStatus: () => {
          reads += 1;
          if (hang && reads === 5) return new Promise<StatusRead>((r) => held.push(r));
          return Promise.resolve({ kind: 'ok' as const, status: { phase: 'sealing' } as never });
        },
      },
      {
        onWelcome: vi.fn(),
        onMessage: vi.fn(),
        onState: vi.fn(),
        onFatal: vi.fn(),
        onFaultChanged: vi.fn(),
      },
    );
    c.start();
    net.last().open();
    net.last().emit({ type: 'error', reason: 'RunEnded:sealing' });
    let seen = net.sockets.length;
    for (let t = 0; t < 300_000; t += 250) {
      timers.advance(250);
      for (let k = 0; k < 4; k++) await Promise.resolve();
      if (net.sockets.length > seen) {
        seen = net.sockets.length;
        net.last().open();
        net.last().emit({ type: 'error', reason: 'RunEnded:sealing' });
        for (const r of held.splice(0)) r({ kind: 'ok', status: { phase: 'sealing' } as never });
        for (let k = 0; k < 4; k++) await Promise.resolve();
      }
    }
    c.stop();
    const total = reads;
    for (let t = 0; t < 120_000; t += 250) {
      timers.advance(250);
      for (let k = 0; k < 4; k++) await Promise.resolve();
    }
    return { total, afterStop: reads - total };
  };
  it('a read in flight when the cap fires starts no second chain, and nothing reads after stop', async () => {
    const plain = await run(false);
    const overlap = await run(true);
    expect(plain.afterStop).toBe(0);
    expect(overlap.afterStop).toBe(0);
    // Over 5 minutes: one chain, so the same reads, give or take the held one.
    expect(overlap.total).toBeLessThanOrEqual(plain.total);
  });
});

describe('Re-place when the socket fails mid-loop', () => {
  it('dismisses nothing: the one sent waits for its answer, the others keep why', () => {
    const { orders, s } = session();
    render(<LostTriggers orders={orders} market={marketAt('3000')} />);
    act(() => {
      s.emit(
        snapshot(10, [
          row,
          { ...row, triggerId: '5', clOrdId: '78' },
          { ...row, triggerId: '6', clOrdId: '79' },
        ]),
      );
      for (const [n, id] of ['4', '5', '6'].entries()) {
        s.emit({
          type: 'triggerCancelled',
          ...base(n + 1, 3),
          triggerId: id,
          reason: 'sessionClosed',
        });
      }
    });
    const real = s.send.bind(s);
    s.send = (text: string) => {
      real(text);
      // The socket drops right after the first placement goes out.
      if (sent(s, 'placeTrigger').length === 1) s.drop();
    };
    act(() => {
      fireEvent.click(rePlace());
    });
    expect(sent(s, 'placeTrigger')).toHaveLength(1);
    const lost = orders.account.lostTriggers();
    expect(lost.map((l) => l.triggerId)).toEqual([4n, 5n, 6n]);
    expect(lost.slice(1).every((l) => !l.sending && l.failed !== null)).toBe(true);
    expect(screen.getByLabelText('cancelled triggers').textContent).toContain('Sent again: 1 of 3');
  });
});

describe('the TP/SL dialog goes with its position', () => {
  const Host = ({ show, onGone }: { show: boolean; onGone: () => void }) => {
    const { orders } = hostSession;
    return (
      <div>
        {show && (
          <TpSl
            orders={orders}
            market={marketAt('1500')}
            instrument={instrument}
            lots={10n}
            onGone={onGone}
          />
        )}
      </div>
    );
  };
  let hostSession: ReturnType<typeof session>;
  it('with the focus inside: the caller is told once', () => {
    hostSession = session();
    const onGone = vi.fn();
    const { rerender } = render(<Host show onGone={onGone} />);
    fireEvent.click(screen.getByRole('button', { name: 'TP/SL XYZ-PERP position' }));
    screen.getByLabelText('take profit price').focus();
    rerender(<Host show onGone={onGone} />);
    expect(onGone).not.toHaveBeenCalled();
    rerender(<Host show={false} onGone={onGone} />);
    expect(onGone).toHaveBeenCalledTimes(1);
  });
  it('closed by the user first: nothing to tell', () => {
    hostSession = session();
    const onGone = vi.fn();
    const { rerender } = render(<Host show onGone={onGone} />);
    const btn = screen.getByRole('button', { name: 'TP/SL XYZ-PERP position' });
    fireEvent.click(btn);
    fireEvent.keyDown(screen.getByLabelText('take profit price'), { key: 'Escape' });
    rerender(<Host show={false} onGone={onGone} />);
    expect(onGone).not.toHaveBeenCalled();
  });
});
