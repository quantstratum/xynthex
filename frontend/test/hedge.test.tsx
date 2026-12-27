// @vitest-environment jsdom
// Hedge mode (ADR 0028): a long and a short leg at once in each derivative,
// each order naming its leg; one way accounts see and send no leg.
import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import type { Instrument } from '../src/store/market';
import type { FillEvent } from '../src/store/account';
import { ledgerRealisedByFill } from '../src/store/ledgerFills';
import { fillsByLeg, historyComplete, positionStats, realizedByFill } from '../src/store/pnl';
import { chartOrders } from '../src/ui/chart/CandleChart';
import { closable, legFor, legText } from '../src/ui/legs';
import { PositionModeSection } from '../src/ui/PositionModeSection';
import { settledKey } from '../src/ui/settledText';
import { stopTicket } from '../src/ui/StopTab';
import { tpSlTickets } from '../src/ui/TpSl';
import { triggerShort } from '../src/ui/triggerText';
import {
  closeAllPlan,
  legCloseProblem,
  liquidationWarning,
  Positions,
  TicketPanel,
} from '../src/ui/Trading';
import { definition, FakeNet, FakeTimers, released } from './fake';

afterEach(cleanup);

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

const leg = (positionSide: 'long' | 'short', lots: string) => ({
  instrument: 42,
  positionSide,
  lots,
});

/** Both streams open on the perp, the order session open, and an account of these legs. */
function venue(positions: readonly object[], positionMode = 'hedge') {
  const net = new FakeNet();
  const options = { url: 'u', token: 't', socket: net.factory, timers: new FakeTimers() };
  const market = new MarketClient(options);
  const orders = new OrdersClient(options);
  market.start();
  const ms = net.last();
  orders.start();
  const s = net.last();
  ms.open();
  ms.emit(welcome);
  ms.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
  market.watchInstrument(42);
  ms.emit({
    type: 'bookSnapshot',
    ...released(2),
    instrument: 42,
    instSeq: '1',
    part: 0,
    lastPart: true,
    levels: [
      { side: 'bid', price: '1999', qty: '900' },
      { side: 'ask', price: '2001', qty: '900' },
    ],
  });
  ms.emit({
    type: 'mark',
    ...released(3),
    instrument: 42,
    instSeq: '2',
    eventT: '4',
    value: '1000',
  });
  s.open();
  s.emit(welcome);
  orders.openSession('off');
  s.emit({
    type: 'sessionInfo',
    session: 3,
    account: 7,
    cod: 'off',
    cashDecimals: 6,
    xyzQuantum: '0.001',
  });
  s.emit({
    type: 'accountSnapshot',
    id: 1,
    seq: '10',
    t: '1',
    positionMode,
    orders: [],
    positions,
    collateral: null,
    liquidation: null,
  });
  const i = market.store.instrument(42) as Instrument;
  const sent = (type: string) =>
    (s.sent as { type: string }[]).filter((m) => m.type === type) as Record<string, unknown>[];
  return { market, orders, s, i, sent, a: orders.account };
}

describe('the account store on a hedged account', () => {
  it('keeps the legs and their net; an update moves its own leg', () => {
    const { a, s } = venue([leg('long', '300'), leg('short', '-100')]);
    expect(a.positionMode()).toBe('hedge');
    expect(a.positionLots(42)).toBe(200n);
    expect(a.positionRows().map((p) => [p.positionSide, p.lots])).toEqual([
      ['long', 300n],
      ['short', -100n],
    ]);
    s.emit({ type: 'position', seq: '11', t: '2', ...leg('short', '-300') });
    expect(a.legLots(42, 'short')).toBe(-300n);
    expect(a.positionLots(42)).toBe(0n);
    // Older than the leg's last: ignored, though newer than the snapshot.
    s.emit({ type: 'position', seq: '10', t: '2', ...leg('short', '-50') });
    expect(a.legLots(42, 'short')).toBe(-300n);
    // A matched pair is two rows, not none.
    expect(a.positionRows().filter((p) => p.lots !== 0n)).toHaveLength(2);
  });

  it('an expiry settles each leg: two rows, and no fill counted as missing', () => {
    const { a, s } = venue([leg('long', '300'), leg('short', '-300')]);
    const row = (positionSide: string, lots: string, cash: string) => ({
      type: 'settled',
      seq: '20',
      t: '5',
      instrument: 42,
      positionSide,
      lots,
      price: '1010.00',
      cash,
    });
    s.emit(row('long', '300', '900'));
    s.emit(row('short', '-300', '-400'));
    s.emit({ type: 'position', seq: '20', t: '5', ...leg('long', '0') });
    s.emit({ type: 'position', seq: '20', t: '5', ...leg('short', '0') });
    expect(a.settlements().map((x) => x.cash)).toEqual([-400n, 900n]);
    expect(new Set(a.settlements().map(settledKey)).size).toBe(2);
    expect(a.fillsUnseen()).toBe(false);
    expect(a.positionLots(42)).toBe(0n);
  });

  it('a one way account has its net position only', () => {
    const { a } = venue([{ instrument: 42, lots: '300' }], 'oneWay');
    expect(a.positionMode()).toBe('oneWay');
    expect(a.positionRows()).toEqual([{ instrument: 42, lots: 300n }]);
  });
});

describe('the fills of a hedged account', () => {
  const fill = (
    seq: bigint,
    side: 'buy' | 'sell',
    price: bigint,
    qty: bigint,
    positionSide?: 'long' | 'short',
  ) =>
    ({
      acctSeq: seq,
      instrument: 42,
      side,
      price,
      qty,
      ...(positionSide === undefined ? {} : { positionSide }),
    }) as unknown as FillEvent;

  it('book against their own leg: opening the other one realises nothing', () => {
    const fills = [
      fill(1n, 'buy', 100n, 3n, 'long'),
      fill(2n, 'sell', 110n, 3n, 'short'),
      fill(3n, 'sell', 105n, 1n, 'long'),
      fill(4n, 'buy', 104n, 1n, 'short'),
      // A liquidation names no leg: it closes the one its side closes.
      fill(5n, 'sell', 90n, 2n),
    ];
    const booked = ledgerRealisedByFill(fills, 1n);
    expect([1n, 2n, 3n, 4n, 5n].map((n) => booked.get(n))).toEqual([0n, 0n, 5n, 6n, -20n]);
    expect(realizedByFill(fills).get(5n)).toBe(-20n);
    expect(fillsByLeg(fills).get('long')).toHaveLength(3);
  });

  it('are one net group on a one way account', () => {
    const fills = [fill(1n, 'buy', 100n, 3n), fill(2n, 'sell', 110n, 5n)];
    expect(fillsByLeg(fills).get(null)).toBe(fills);
    expect(ledgerRealisedByFill(fills, 1n).get(2n)).toBe(30n);
  });
});

describe('what an order does to a leg', () => {
  it('is named by its side and Open or Close', () => {
    expect(legFor('buy', 'open')).toBe('long');
    expect(legFor('sell', 'open')).toBe('short');
    expect(legFor('sell', 'close')).toBe('long');
    expect(legFor('buy', 'close')).toBe('short');
    expect(legText('buy', 'short')).toBe('close short');
  });

  it('a close is at most the leg, less the resting orders that close it when it can rest', () => {
    const { a, i, s } = venue([leg('long', '300')]);
    s.emit({
      type: 'accountSnapshot',
      id: 1,
      seq: '12',
      t: '1',
      positionMode: 'hedge',
      orders: [
        {
          orderId: '5',
          clOrdId: '5',
          session: 3,
          instrument: 42,
          side: 'sell',
          positionSide: 'long',
          price: '2100',
          qty: '200',
          leaves: '200',
          cumQty: '0',
          status: 'New',
          tif: 'gtc',
          postOnly: false,
        },
      ],
      positions: [leg('long', '300')],
      collateral: null,
      liquidation: null,
    });
    expect(a.openOrders()).toHaveLength(1);
    expect(closable(a, 42, 'long', false)).toBe(300n);
    expect(closable(a, 42, 'long', true)).toBe(100n);
    expect(legCloseProblem(a, i, 'long', '3', false)).toBeNull();
    expect(legCloseProblem(a, i, 'long', '3.01', false)).toBe('At most 3.00 (your long)');
    expect(legCloseProblem(a, i, 'long', '2', true)).toBe('At most 1.00 left to close');
    expect(legCloseProblem(a, i, 'short', '1', false)).toBe('No short position to close');
  });

  it('in liquidation only what lowers the net exposure passes without a warning', () => {
    const { i } = venue([]);
    expect(liquidationWarning(i, 'sell', '1', 200n, true)).toBeNull();
    expect(liquidationWarning(i, 'buy', '1', 200n, true)).toMatch(/raises your net XYZ-PERP/);
  });
});

describe('the ticket', () => {
  const type = () => fireEvent.click(screen.getByRole('button', { name: 'Market' }));
  const quantity = (v: string) => {
    fireEvent.change(screen.getByLabelText('quantity'), { target: { value: v } });
  };

  it('opens a short beside a long, and says so on the button', () => {
    const { market, orders, i, sent } = venue([leg('long', '300')]);
    render(<TicketPanel orders={orders} instrument={i} market={market.store} />);
    fireEvent.click(screen.getByRole('button', { name: 'Sell / Short' }));
    type();
    quantity('1');
    expect(screen.queryByLabelText(/reduce only/i)).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: /^Open short 1/ }));
    expect(sent('newOrder')).toMatchObject([{ side: 'sell', positionSide: 'short', qty: '100' }]);
    expect(sent('newOrder')[0]).not.toHaveProperty('reduceOnly');
  });

  it('Close names the leg the side closes and never sends more than it', () => {
    const { market, orders, i, sent } = venue([leg('long', '300')]);
    render(<TicketPanel orders={orders} instrument={i} market={market.store} />);
    const effect = screen.getByRole('group', { name: 'open or close' });
    fireEvent.click(within(effect).getByRole('button', { name: 'Close' }));
    fireEvent.click(screen.getByRole('button', { name: 'Sell / Close long' }));
    type();
    quantity('4');
    expect(screen.getByRole<HTMLButtonElement>('button', { name: /^Close long/ }).disabled).toBe(
      true,
    );
    quantity('3');
    fireEvent.click(screen.getByRole('button', { name: /^Close long 3/ }));
    expect(sent('newOrder')).toMatchObject([{ side: 'sell', positionSide: 'long', qty: '300' }]);
  });

  it('TP/SL on position picks the leg by name, not by the side (QA N147)', () => {
    const { market, orders, i, sent } = venue([leg('long', '300'), leg('short', '-200')]);
    render(<TicketPanel orders={orders} instrument={i} market={market.store} />);
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }));
    fireEvent.change(screen.getByLabelText('trigger type'), { target: { value: 'tpsl' } });
    expect(screen.queryByRole('group', { name: 'open or close' })).toBeNull();
    const pick = within(screen.getByRole('group', { name: 'position to protect' }));
    expect(screen.getByText(/^Each closes up to your long at fire time, at most 3/)).toBeTruthy();
    fireEvent.click(pick.getByRole('button', { name: 'Short' }));
    expect(screen.getByText(/^Each closes up to your short at fire time, at most 2/)).toBeTruthy();
    // The side is the one that closes the leg, and picks it too.
    const closes = screen.getByRole('button', { name: 'Buy / Close short' });
    expect(closes.getAttribute('aria-pressed')).toBe('true');
    fireEvent.click(screen.getByRole('button', { name: 'Sell / Close long' }));
    expect(pick.getByRole('button', { name: 'Long' }).getAttribute('aria-pressed')).toBe('true');
    fireEvent.click(closes);
    fireEvent.change(screen.getByLabelText(/stop loss/i), { target: { value: '3000' } });
    fireEvent.click(screen.getByRole('button', { name: 'Place TP/SL on short' }));
    expect(sent('placeTrigger')).toMatchObject([{ side: 'buy', positionSide: 'short' }]);
  });

  it('TP/SL starts on the only leg held, and the other cannot be picked', () => {
    const { market, orders, i } = venue([leg('short', '-200')]);
    render(<TicketPanel orders={orders} instrument={i} market={market.store} />);
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }));
    fireEvent.change(screen.getByLabelText('trigger type'), { target: { value: 'tpsl' } });
    const long = screen.getByRole<HTMLButtonElement>('button', { name: 'Long' });
    expect([long.disabled, long.title]).toEqual([true, 'No long position']);
    expect(screen.getByRole('button', { name: 'Place TP/SL on short' })).toBeTruthy();
  });

  it('a one way account sees no Open and Close and names no leg', () => {
    const { market, orders, i, sent } = venue([], 'oneWay');
    render(<TicketPanel orders={orders} instrument={i} market={market.store} />);
    expect(screen.queryByRole('group', { name: 'open or close' })).toBeNull();
    type();
    quantity('1');
    fireEvent.click(screen.getByRole('button', { name: /^Buy 1/ }));
    expect(sent('newOrder')).toHaveLength(1);
    expect(sent('newOrder')[0]).not.toHaveProperty('positionSide');
  });
});

describe('the chart', () => {
  it('its tags and their buttons say what an order does to its leg (QA N146)', () => {
    const order = (positionSide?: 'long' | 'short') => ({
      orderId: 9n,
      instrument: 42,
      side: 'sell',
      price: 1100n,
      leaves: 100n,
      ...(positionSide === undefined ? {} : { positionSide }),
    });
    const { market, i } = venue([]);
    const tag = (o: object) =>
      chartOrders(
        { account: { openOrders: () => [o], openTriggers: () => [] } } as unknown as OrdersClient,
        market.store,
        i,
      )[0];
    expect(tag(order('long'))?.text).toMatch(/^LMT SELL 1(\.00)? close long @ /);
    expect(tag(order('long'))?.label).toMatch(/^Cancel sell 1(\.00)? close long @ /);
    expect(tag(order('short'))?.text).toMatch(/ open short @ /);
    expect(tag(order())?.text).toMatch(/^LMT SELL 1(\.00)? @ /);
    expect(tag(order())?.parts).toBeNull();
  });
});

describe('positions and their triggers', () => {
  it('a row per leg, each with its own Close', () => {
    const { market, orders } = venue([leg('long', '300'), leg('short', '-300')]);
    const closed: unknown[] = [];
    render(<Positions orders={orders} market={market.store} onClose={(...x) => closed.push(x)} />);
    expect(screen.getByRole('button', { name: 'Close XYZ-PERP long position' })).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Close XYZ-PERP short position' }));
    expect(closed).toEqual([[42, 'buy', 300n]]);
  });

  it('close all closes each leg, the larger one first', () => {
    const { market, a } = venue([leg('long', '100'), leg('short', '-300')]);
    expect(closeAllPlan(a.positionRows(), market.store).tickets).toMatchObject([
      { side: 'buy', positionSide: 'short', qty: 300n },
      { side: 'sell', positionSide: 'long', qty: 100n },
    ]);
  });

  it('a TP/SL and a stop name their leg and no reduce only', () => {
    const { i } = venue([]);
    expect(tpSlTickets(i, -300n, '900', '', 'mark', null, 'short')).toMatchObject([
      { side: 'buy', positionSide: 'short', reduceOnly: false, qty: 300n },
    ]);
    const form = {
      kind: 'stopMarket' as const,
      side: 'sell' as const,
      source: 'mark' as const,
      level: '900',
      price: '',
      tif: 'gtc' as const,
      qty: '1',
      reduceOnly: true,
      leg: 'long' as const,
    };
    const t = stopTicket(i, form, 300n);
    expect(t).toMatchObject({ positionSide: 'long', reduceOnly: false });
    if (typeof t === 'string') throw new Error(t);
    const shape = { ...t, positionSide: 'long' as const, oco: 0n };
    expect(triggerShort(shape)).toBe('SL');
    expect(triggerShort({ ...shape, positionSide: 'short' })).toBe('STP');
  });
});

describe('a TP/SL already on a leg', () => {
  it('is changed: the new one is placed and names the leg', () => {
    const { orders, i, sent } = venue([leg('long', '300')]);
    const t = tpSlTickets(i, 300n, '', '900', 'mark', null, 'long');
    if (typeof t === 'string') throw new Error(t);
    expect(orders.replaceTriggers([9n], t)).toBe(true);
    expect(sent('placeTrigger')).toMatchObject([{ side: 'sell', positionSide: 'long' }]);
    // One that opens is no TP/SL.
    const opens = t.map((x) => ({ ...x, side: 'buy' as const }));
    expect(orders.replaceTriggers([9n], opens)).toBe(false);
  });
});

describe('a pair carried from an earlier run', () => {
  it('does not count as a complete history though its net is flat', () => {
    const { a } = venue([leg('short', '-300')]);
    const sold = [
      { acctSeq: 1n, side: 'sell', price: 100n, qty: 300n, positionSide: 'long' },
    ] as unknown as FillEvent[];
    const account = {
      runFills: () => sold,
      positionLots: (id: number) => a.positionLots(id),
      legLots: (id: number, l: 'long' | 'short') => a.legLots(id, l),
      ledgerFull: () => false,
      replayGap: () => null,
      isReplaying: () => false,
    };
    expect(positionStats(account, 42, -300n).complete).toBe(true);
    expect(historyComplete(account, 42)).toBe(false);
  });
});

describe('the position mode in Account', () => {
  it('asks the venue, and says why it refused or that it changed', () => {
    const { orders, s, sent, a } = venue([], 'oneWay');
    render(<PositionModeSection orders={orders} />);
    const hedge = () => screen.getByRole('button', { name: 'Hedge' });
    fireEvent.click(hedge());
    fireEvent.click(hedge());
    expect(sent('setPositionMode')).toMatchObject([{ mode: 'hedge' }]);
    const answer = (type: string, seq: string, extra: object) => {
      act(() => {
        s.emit({
          type,
          session: 3,
          acctSeq: seq,
          seq,
          index: 0,
          t: '1',
          replayed: false,
          reqRef: sent('setPositionMode').at(-1)?.['reqId'],
          reqSession: 3,
          ...extra,
        });
      });
    };
    answer('positionModeRejected', '20', { reason: 'LiveOrder' });
    expect(screen.getByRole('status').textContent).toMatch(/cancel your open orders/);
    expect(a.positionMode()).toBe('oneWay');
    fireEvent.click(hedge());
    answer('positionModeChanged', '21', { mode: 'hedge' });
    expect(a.positionMode()).toBe('hedge');
    expect(hedge().getAttribute('aria-pressed')).toBe('true');
    expect(screen.getByRole('status').textContent).toMatch(/^Changed/);
  });
});
