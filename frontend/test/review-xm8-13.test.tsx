// @vitest-environment jsdom
// XM8-13 review: the reviewer's probes, as tests. Lost triggers are this
// tab's sessions' only and re-placed by (session, group); the seal wait
// backs off on any other refusal; "already across" is the venue's exact
// comparison; Escape on a confirm keeps the popover; money and CSV rules.
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { Connection } from '../src/client/connection';
import { OrdersClient } from '../src/client/orders';
import type { Instrument, MarketStore } from '../src/store/market';
import { exact, exactRoundEven, publishedFromWire, type Ticks } from '../src/units';
import { LostTriggers } from '../src/ui/OpenTriggers';
import { StopTab } from '../src/ui/StopTab';
import { triggerCrossed } from '../src/ui/triggerCross';
import { TpSl } from '../src/ui/TpSl';
import { csvField } from '../src/ui/RunStates';
import { farPriceNote } from '../src/ui/Trading';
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

const marketAt = (mark: string) =>
  ({
    instrument: () => instrument,
    subscribe: () => () => undefined,
    version: () => 0,
    connectionState: () => 'open',
    trades: () => [],
    mark: () => publishedFromWire(mark),
    indexValue: () => null,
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

/** Sockets opened in 60 s after a seal, with every later attempt refused `reason`. */
async function attemptsAfterSeal(
  reason: string,
  phase: string,
): Promise<{ n: number; sealWait: boolean }> {
  const net = new FakeNet();
  const timers = new FakeTimers();
  const c = new Connection(
    {
      url: 'u',
      token: 't',
      socket: net.factory,
      timers,
      readStatus: () => Promise.resolve({ kind: 'ok' as const, status: { phase } as never }),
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
  const before = net.sockets.length;
  let seen = before;
  for (let t = 0; t < 60_000; t += 250) {
    timers.advance(250);
    await Promise.resolve();
    await Promise.resolve();
    if (net.sockets.length > seen) {
      seen = net.sockets.length;
      net.last().open();
      net.last().emit({ type: 'error', reason });
    }
  }
  c.stop();
  return { n: net.sockets.length - before, sealWait: c.sealWait() };
}

describe('the seal wait ends with the seal', () => {
  for (const reason of ['SessionLimit', 'IngressFull:hub', 'EdgeNotReady']) {
    it(`after a seal, a status that says live and ${reason} refusals back off`, async () => {
      const r = await attemptsAfterSeal(reason, 'live');
      expect(r.sealWait).toBe(false);
      // Backoff from 0.5 s doubling to the 30 s cap: a handful a minute, not 31.
      expect(r.n).toBeLessThanOrEqual(10);
    });
  }
  it('a seal that goes on (sealing on the status and the socket) tries about once a minute', async () => {
    const r = await attemptsAfterSeal('RunEnded:sealing', 'sealing');
    expect(r.sealWait).toBe(true);
    expect(r.n).toBeLessThanOrEqual(2);
  });
});

const row = {
  triggerId: '4',
  clOrdId: '77',
  session: 9,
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

const cancelled = (acctSeq: number, triggerId: string, owner: number) => ({
  type: 'triggerCancelled',
  acctSeq: String(acctSeq),
  seq: String(10 + acctSeq),
  index: 0,
  t: '2',
  session: owner,
  replayed: false,
  reqRef: '0',
  reqSession: 0,
  triggerId,
  reason: 'sessionClosed',
});

describe("lost triggers are this tab's", () => {
  it('another session of the account loses its trigger: no Re-place here, an event only', () => {
    const { orders, s } = session();
    render(<LostTriggers orders={orders} market={marketAt('1500')} />);
    act(() => {
      s.emit({
        type: 'accountSnapshot',
        id: 9,
        seq: '10',
        t: '1',
        orders: [],
        triggers: [row],
        positions: [],
        collateral: null,
        liquidation: null,
      });
      s.emit(cancelled(1, '4', 9));
    });
    expect(screen.queryByLabelText('cancelled triggers')).toBeNull();
    expect(sent(s, 'placeTrigger')).toEqual([]);
    expect(orders.account.triggerEvents()[0]).toMatchObject({
      what: 'cancelled',
      reason: 'sessionClosed',
    });
  });

  it("two of this tab's sessions each lost a pair in group 1: both pairs go whole, each leaves on its accept", () => {
    const { orders, s } = session();
    // This tab reopened: sessions 3 then 5 are both its own.
    s.emit({
      type: 'sessionInfo',
      session: 5,
      account: 7,
      cod: 'off',
      cashDecimals: 6,
      xyzQuantum: '0.001',
    });
    render(<LostTriggers orders={orders} market={marketAt('1500')} />);
    const leg = (id: string, cl: string, sess: number, op: string, level: string) => ({
      ...row,
      triggerId: id,
      clOrdId: cl,
      session: sess,
      op,
      level,
      oco: '1',
    });
    const A = [leg('4', '1', 3, 'atOrAbove', '3200'), leg('5', '2', 3, 'atOrBelow', '2800')];
    const B = [leg('6', '1', 5, 'atOrAbove', '3300'), leg('7', '2', 5, 'atOrBelow', '2700')];
    act(() => {
      s.emit({
        type: 'accountSnapshot',
        id: 9,
        seq: '10',
        t: '1',
        orders: [],
        triggers: [...A, ...B],
        positions: [],
        collateral: null,
        liquidation: null,
      });
      ['4', '5', '6', '7'].forEach((id, n) => {
        s.emit(cancelled(n + 1, id, 0));
      });
    });
    expect(orders.account.lostTriggers()).toHaveLength(4);
    fireEvent.click(screen.getByRole('button', { name: 'Re-place' }));
    const again = sent(s, 'placeTrigger');
    expect(again.map((m) => m['level'])).toEqual(['3200', '2800', '3300', '2700']);
    // Each pair is its own group: the first leg's new client id.
    expect(again[1]?.['oco']).toBe(again[0]?.['clOrdId']);
    expect(again[3]?.['oco']).toBe(again[2]?.['clOrdId']);
    expect(again[2]?.['oco']).not.toBe(again[0]?.['oco']);
    // Sent, not yet accepted: still listed.
    expect(orders.account.lostTriggers()).toHaveLength(4);
    act(() => {
      for (const [n, m] of again.slice(0, 2).entries()) {
        s.emit({
          type: 'triggerAccepted',
          acctSeq: String(20 + n),
          seq: String(30 + n),
          index: 0,
          t: '3',
          replayed: false,
          reqRef: m['reqId'],
          reqSession: 5,
          ...row,
          session: 5,
          triggerId: String(40 + n),
          clOrdId: m['clOrdId'],
          oco: m['oco'],
          level: m['level'],
        });
      }
      s.emit({
        type: 'triggerRejected',
        acctSeq: '30',
        seq: '40',
        index: 0,
        t: '3',
        session: 5,
        replayed: false,
        reqRef: again[2]?.['reqId'],
        reqSession: 5,
        clOrdId: again[2]?.['clOrdId'],
        reason: 'invalid',
      });
    });
    const left = orders.account.lostTriggers();
    expect(left.map((l) => l.triggerId)).toEqual([6n, 7n]);
    expect(left[0]?.failed).toBe('invalid');
    expect(screen.getByLabelText('cancelled triggers').textContent).toContain('not placed again');
  });
});

describe("already across is the venue's comparison", () => {
  const at = (v: string) => exact(publishedFromWire(v));
  const level = 3000n as Ticks; // 1500.0 at a 0.5 tick
  it('at or below: only a value at or under the level', () => {
    expect(triggerCrossed('atOrBelow', level, instrument, at('1500.3'))).toBe(false);
    expect(triggerCrossed('atOrBelow', level, instrument, at('1500'))).toBe(true);
    expect(triggerCrossed('atOrBelow', level, instrument, at('1499.7'))).toBe(true);
  });
  it('at or above: only a value at or over the level', () => {
    expect(triggerCrossed('atOrAbove', level, instrument, at('1499.8'))).toBe(false);
    expect(triggerCrossed('atOrAbove', level, instrument, at('1500'))).toBe(true);
    expect(triggerCrossed('atOrAbove', level, instrument, at('1500.3'))).toBe(true);
  });
  it('mark 1500.3 and a sell stop at 1500: no warning, no confirm, the published mark shown', () => {
    const { orders, s } = session();
    render(<StopTab orders={orders} instrument={instrument} market={marketAt('1500.3')} />);
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }));
    fireEvent.change(screen.getByLabelText('trigger source'), { target: { value: 'mark' } });
    fireEvent.change(screen.getByLabelText('trigger price'), { target: { value: '1500' } });
    fireEvent.change(screen.getByLabelText('trigger quantity'), { target: { value: '0.10' } });
    expect(screen.getByLabelText('trigger preview').textContent).toContain('now 1,500.30');
    expect(screen.queryByRole('alert')).toBeNull();
    fireEvent.submit(screen.getByRole('form', { name: 'stop orders' }));
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(sent(s, 'placeTrigger')).toHaveLength(1);
  });
});

describe('the TP/SL popover', () => {
  it('Escape on its confirm closes the confirm only, and keeps the prices', () => {
    const { orders } = session();
    render(<TpSl orders={orders} market={marketAt('1500')} instrument={instrument} lots={10n} />);
    fireEvent.click(screen.getByRole('button', { name: 'TP/SL XYZ-PERP position' }));
    fireEvent.change(screen.getByLabelText('take profit price'), { target: { value: '1400' } });
    fireEvent.click(screen.getByRole('button', { name: 'Place TP/SL' }));
    const keep = screen.getByRole('button', { name: 'Keep' });
    expect(document.activeElement).toBe(keep);
    fireEvent.keyDown(keep, { key: 'Escape' });
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(screen.getByRole('dialog', { name: 'TP/SL XYZ-PERP position' })).toBeTruthy();
    expect(screen.getByLabelText<HTMLInputElement>('take profit price').value).toBe('1400');
  });
});

describe('money and CSV', () => {
  it('half to even matches a rational reference on 20000 values', () => {
    const ref = (m: bigint, s: number, to: number): bigint => {
      // Half to even through rationals: 2 * m vs den.
      const den = 10n ** BigInt(s - to);
      const neg = m < 0n;
      const a = neg ? -m : m;
      let q = a / den;
      const r = a - q * den;
      if (2n * r > den || (2n * r === den && q % 2n === 1n)) q += 1n;
      return neg ? -q : q;
    };
    let bad = 0;
    let seed = 12345;
    const rnd = () => {
      seed = (seed * 1103515245 + 12345) % 2147483648;
      return seed;
    };
    for (let k = 0; k < 20000; k++) {
      const s = 2 + (rnd() % 6);
      const m = BigInt(rnd() % 2000001) - 1000000n;
      const got = exactRoundEven({ mantissa: m, scale: s }, 2);
      const want = ref(m, s, 2);
      if (got.mantissa !== want || got.scale !== 2) bad += 1;
    }
    expect(bad).toBe(0);
  });
  it('the CSV guard leaves only plain negative numbers unprefixed', () => {
    const want: Record<string, string> = {
      '-1': '-1',
      '-0.085': '-0.085',
      '-12.50': '-12.50',
      '-A1': "'-A1",
      '-1+2': "'-1+2",
      '=1+1': "'=1+1",
      '+1': "'+1",
      '@x': "'@x",
      '\t1': "'\t1",
      '-1e5': "'-1e5",
      '- 1': "'- 1",
      '-1.': "'-1.",
      '-.5': "'-.5",
      'a,b': '"a,b"',
      '"q"': '"""q"""',
    };
    for (const [k, v] of Object.entries(want)) expect(csvField(k)).toBe(v);
  });
});

describe('the far-limit confirm on options', () => {
  const option = {
    ...instrument,
    symbol: 'XYZ-20270128-1000-C',
    kind: 'Option',
    tick: publishedFromWire('0.05'),
  } as unknown as Instrument;
  const cheap = {
    mark: () => publishedFromWire('0.10'),
    top: () => null,
    // The band is 5% of the index: wide enough that these stay inside it.
    indexValue: () => ({ value: publishedFromWire('100'), stale: false, eventT: 0n }),
  } as unknown as MarketStore;
  it('a buy at the ask of a cheap option is not far: under 20 ticks away', () => {
    expect(farPriceNote(option, 4n as Ticks, 'buy', cheap)).toBeNull();
  });
  it('an option more than 5% and 20 ticks away still asks', () => {
    expect(farPriceNote(option, 40n as Ticks, 'buy', cheap)?.text).toMatch(
      /^Limit 1,900\.0% through the market/,
    );
  });
  it('a perpetual has no 20 tick floor: beyond 5% is beyond its price band', () => {
    const perp = {
      mark: () => publishedFromWire('0.10'),
      top: () => null,
      indexValue: () => null,
    } as unknown as MarketStore;
    expect(
      farPriceNote(
        { ...option, kind: 'Perpetual' } as unknown as Instrument,
        4n as Ticks,
        'buy',
        perp,
      )?.text,
    ).toBe('Rejected above 0.10, where the price band ends');
  });
});
