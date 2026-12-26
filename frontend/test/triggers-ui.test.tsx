// @vitest-environment jsdom
// XM8-15b: the Stop tab, TP/SL and the open triggers panel send the trigger
// requests of the wire (ws-triggers.json) and show the account view's open
// triggers; the "Needs backend" marks for stops are gone.
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { OrdersClient } from '../src/client/orders';
import type { Instrument, MarketStore } from '../src/store/market';
import { publishedFromWire } from '../src/units';
import { LostTriggers, OpenTriggers } from '../src/ui/OpenTriggers';
import { accountTimeline } from '../src/ui/Portfolio';
import { StopTab, sourcesOf, triggerOp } from '../src/ui/StopTab';
import { TicketPanel } from '../src/ui/Trading';
import { pairRefusalText, TpSl, tpSlTickets } from '../src/ui/TpSl';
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

/** The market the Stop tab reads: the instrument, a mark of 1500 and no trades. */
const market = {
  instrument: () => instrument,
  subscribe: () => () => undefined,
  version: () => 0,
  connectionState: () => 'open',
  trades: () => [],
  mark: () => publishedFromWire('1500'),
  indexValue: () => null,
} as unknown as MarketStore;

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

describe('trigger orders in the UI', () => {
  it('stops trigger toward the side, take profits away from it', () => {
    expect(triggerOp('stop', 'buy')).toBe('atOrAbove');
    expect(triggerOp('stop', 'sell')).toBe('atOrBelow');
    expect(triggerOp('takeProfit', 'buy')).toBe('atOrBelow');
    expect(triggerOp('takeProfit', 'sell')).toBe('atOrAbove');
  });

  it('the Stop tab places a stop limit and shows the venue accepted it', () => {
    const { orders, s } = session();
    render(<StopTab orders={orders} instrument={instrument} market={market} />);
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }));
    fireEvent.change(screen.getByLabelText('trigger type'), { target: { value: 'stopLimit' } });
    fireEvent.change(screen.getByLabelText('trigger source'), { target: { value: 'mark' } });
    fireEvent.change(screen.getByLabelText('trigger price'), { target: { value: '1400' } });
    fireEvent.change(screen.getByLabelText('limit price'), { target: { value: '1399.5' } });
    fireEvent.change(screen.getByLabelText('trigger quantity'), { target: { value: '0.10' } });
    fireEvent.click(screen.getByLabelText('reduce only'));
    fireEvent.click(screen.getByRole('button', { name: /^Place stop limit/ }));
    const [m] = sent(s, 'placeTrigger');
    expect(m).toMatchObject({
      instrument: 42,
      side: 'sell',
      qty: '10',
      source: 'mark',
      op: 'atOrBelow',
      level: '2800',
      ordType: 'limit',
      price: '2799',
      tif: 'gtc',
      reduceOnly: true,
      oco: '0',
    });
    act(() => {
      s.emit({
        type: 'triggerAccepted',
        acctSeq: '1',
        seq: '10',
        index: 0,
        t: '1',
        replayed: false,
        reqRef: m?.['reqId'],
        reqSession: 3,
        ...row,
        triggerId: '1',
        clOrdId: m?.['clOrdId'],
      });
    });
    expect(screen.getByRole('status').textContent).toBe('Trigger resting at the venue');
  });

  it('previews the level against the source and warns when it fires at once', () => {
    const { orders } = session();
    render(<StopTab orders={orders} instrument={instrument} market={market} />);
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }));
    fireEvent.change(screen.getByLabelText('trigger source'), { target: { value: 'mark' } });
    fireEvent.change(screen.getByLabelText('trigger quantity'), { target: { value: '0.10' } });
    // A sell stop at 1400 under a mark of 1500: not crossed.
    fireEvent.change(screen.getByLabelText('trigger price'), { target: { value: '1400' } });
    const preview = screen.getByLabelText('trigger preview');
    expect(preview.textContent).toContain('mark ≤ 1,400.00');
    expect(preview.textContent).toContain('now 1,500.00');
    expect(preview.textContent).toContain('140.00 USDC');
    expect(screen.queryByRole('alert')).toBeNull();
    // At 1600 the mark is already below it.
    fireEvent.change(screen.getByLabelText('trigger price'), { target: { value: '1600' } });
    expect(screen.getByRole('alert').textContent).toContain('Already across the level');
  });

  it('refuses a trigger price off the tick and sends nothing', () => {
    const { orders, s } = session();
    render(<StopTab orders={orders} instrument={instrument} market={market} />);
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }));
    fireEvent.change(screen.getByLabelText('trigger price'), { target: { value: '1400.25' } });
    fireEvent.change(screen.getByLabelText('trigger quantity'), { target: { value: '0.10' } });
    fireEvent.click(screen.getByRole('button', { name: /^Place stop market/ }));
    expect(sent(s, 'placeTrigger')).toEqual([]);
    expect(screen.getByText(/Trigger price must be/)).toBeTruthy();
  });

  it('TP/SL on a long places two reduce-only sells in one OCO group', () => {
    const { orders, s } = session();
    render(<TpSl orders={orders} market={market} instrument={instrument} lots={10n} />);
    fireEvent.click(screen.getByRole('button', { name: 'TP/SL XYZ-PERP position' }));
    fireEvent.change(screen.getByLabelText('take profit price'), { target: { value: '1600' } });
    fireEvent.change(screen.getByLabelText('stop loss price'), { target: { value: '1400' } });
    fireEvent.click(screen.getByRole('button', { name: 'Place TP/SL' }));
    const [tp, sl] = sent(s, 'placeTrigger');
    expect(tp).toMatchObject({ side: 'sell', op: 'atOrAbove', level: '3200', reduceOnly: true });
    expect(sl).toMatchObject({ side: 'sell', op: 'atOrBelow', level: '2800', reduceOnly: true });
    expect(tp?.['oco']).toBe(tp?.['clOrdId']);
    expect(sl?.['oco']).toBe(tp?.['clOrdId']);
    expect(tp?.['qty']).toBe('10');
  });

  it('an OCO pair whose second leg cannot be sent cancels the first', () => {
    const { orders, s } = session();
    const t = tpSlTickets(instrument, 10n, '1600', '1400', 'mark');
    if (typeof t === 'string') throw new Error(t);
    const [a, b] = t;
    if (a === undefined || b === undefined) throw new Error('two legs');
    // The connection takes the first leg, then refuses the second.
    const client = orders as unknown as { send: (m: { type: string }) => boolean };
    const send = client.send.bind(orders);
    let legs = 0;
    client.send = (m) => {
      if (m.type === 'placeTrigger' && ++legs === 2) return false;
      return send(m);
    };
    expect(orders.placeOco(a, b)).toBe(0);
    client.send = send;
    const [first] = sent(s, 'placeTrigger');
    expect(sent(s, 'cancelTrigger')).toMatchObject([{ clOrdId: first?.['clOrdId'] }]);
  });

  it('a pair whose leg the venue refuses cancels the other leg and says why (XM8-18)', () => {
    const { orders, s } = session();
    const t = tpSlTickets(instrument, 10n, '1600', '1400', 'mark');
    if (typeof t === 'string') throw new Error(t);
    const [a, b] = t;
    if (a === undefined || b === undefined) throw new Error('two legs');
    expect(orders.placeOco(a, b)).toBe(2);
    const [first, second] = sent(s, 'placeTrigger');
    s.emit({
      type: 'triggerRejected',
      acctSeq: '4',
      seq: '104',
      index: 0,
      t: '2',
      session: 3,
      replayed: false,
      reqRef: second?.['reqId'],
      reqSession: 3,
      clOrdId: second?.['clOrdId'],
      reason: 'quantityOutOfRange',
    });
    expect(sent(s, 'cancelTrigger')).toMatchObject([{ clOrdId: first?.['clOrdId'] }]);
    expect(orders.pairRefusal()).toEqual({
      instrument: instrument.id,
      reason: 'quantityOutOfRange',
    });
    render(<TpSl orders={orders} market={market} instrument={instrument} lots={10n} />);
    expect(screen.getByText(pairRefusalText('quantityOutOfRange'))).toBeTruthy();
  });

  it('a refused cancel of an accepted leg is not a refused pair (XM8-18)', () => {
    const { orders, s } = session();
    const t = tpSlTickets(instrument, 10n, '1600', '1400', 'mark');
    if (typeof t === 'string') throw new Error(t);
    const [a, b] = t;
    if (a === undefined || b === undefined) throw new Error('two legs');
    expect(orders.placeOco(a, b)).toBe(2);
    const legs = sent(s, 'placeTrigger');
    const base = (acctSeq: number) => ({
      acctSeq: String(acctSeq),
      seq: String(100 + acctSeq),
      index: 0,
      t: '2',
      session: 3,
      replayed: false,
      reqSession: 3,
    });
    legs.forEach((leg, n) => {
      s.emit({
        type: 'triggerAccepted',
        ...base(n + 1),
        reqRef: leg['reqId'],
        triggerId: String(40 + n),
        clOrdId: leg['clOrdId'],
        oco: leg['oco'],
        instrument: instrument.id,
        side: 'sell',
        qty: '10',
        source: 'mark',
        op: n === 0 ? 'atOrAbove' : 'atOrBelow',
        level: n === 0 ? '1600' : '1400',
        ordType: 'market',
        price: '0',
        tif: '',
        reduceOnly: true,
      });
    });
    s.emit({
      type: 'triggerRejected',
      ...base(3),
      reqRef: '0',
      clOrdId: legs[0]?.['clOrdId'],
      reason: 'unknownTrigger',
    });
    expect(sent(s, 'cancelTrigger')).toHaveLength(0);
    expect(orders.pairRefusal()).toBeNull();
  });

  it('TP/SL says each leg closes up to the position at fire time', () => {
    const { orders } = session();
    render(<TpSl orders={orders} market={market} instrument={instrument} lots={-10n} />);
    fireEvent.click(screen.getByRole('button', { name: 'TP/SL XYZ-PERP position' }));
    expect(screen.getByText(/closes up to the position at fire time, at most 0.10/)).toBeTruthy();
  });

  it('TP/SL needs a position and a price', () => {
    expect(tpSlTickets(instrument, 0n, '1', '', 'mark')).toBe('No position to protect');
    expect(tpSlTickets(instrument, -5n, '', '', 'mark')).toBe('Set a take profit or a stop loss');
    const one = tpSlTickets(instrument, -5n, '', '1600', 'last');
    expect(one).toMatchObject([{ side: 'buy', op: 'atOrAbove', qty: 5n }]);
  });

  it('heads the open triggers as the other panels do (XM8-17)', () => {
    const { orders } = session();
    render(<OpenTriggers orders={orders} market={market} />);
    const h = screen.getByRole('heading', { name: 'Open triggers' });
    expect(h.className).toMatch(/tabHeading/);
    expect(h.parentElement?.className).toMatch(/tabs/);
  });

  it('lists the open triggers and cancels one of this session', () => {
    const { orders, s } = session();
    render(<OpenTriggers orders={orders} market={market} />);
    expect(screen.getByText('No open triggers')).toBeTruthy();
    act(() => {
      s.emit({
        type: 'accountSnapshot',
        id: 9,
        seq: '10',
        t: '1',
        orders: [],
        triggers: [row, { ...row, triggerId: '5', clOrdId: '78', session: 2, level: '2700' }],
        positions: [],
        collateral: null,
        liquidation: null,
      });
    });
    const own = screen.getByRole<HTMLButtonElement>('button', {
      name: 'Cancel sell stop XYZ-PERP at 1,400.00',
    });
    const other = screen.getByRole<HTMLButtonElement>('button', {
      name: 'Cancel sell stop XYZ-PERP at 1,350.00',
    });
    expect(own.disabled).toBe(false);
    expect(other.disabled).toBe(true);
    fireEvent.click(own);
    expect(sent(s, 'cancelTrigger')).toMatchObject([{ clOrdId: '77' }]);
    act(() => {
      s.emit({ type: 'openTrigger', seq: '11', t: '2', status: 'cancelled', ...row });
    });
    expect(
      screen.queryByRole('button', { name: 'Cancel sell stop XYZ-PERP at 1,400.00' }),
    ).toBeNull();
  });

  it('the ticket has the Stop tab, not a Needs backend mark for stops', () => {
    const { orders } = session();
    render(<TicketPanel orders={orders} instrument={instrument} />);
    expect(screen.queryByTitle(/stop orders/)).toBeNull();
    expect(screen.queryByLabelText(/Stop: needs backend/)).toBeNull();
    expect(screen.queryByTitle(/stop and trigger orders/)).toBeNull();
    expect(screen.getByLabelText('stop orders')).toBeTruthy();
  });

  it('TP/SL already across its level warns and asks before placing', () => {
    const { orders, s } = session();
    render(<TpSl orders={orders} market={market} instrument={instrument} lots={10n} />);
    fireEvent.click(screen.getByRole('button', { name: 'TP/SL XYZ-PERP position' }));
    // A stop loss at 1600 on a long: the mark of 1500 is already below it.
    fireEvent.change(screen.getByLabelText('stop loss price'), { target: { value: '1600' } });
    expect(screen.getByRole('alert').textContent).toContain(
      'Stop loss 1,600.00: mark 1,500.00 now',
    );
    fireEvent.click(screen.getByRole('button', { name: 'Place TP/SL' }));
    expect(sent(s, 'placeTrigger')).toEqual([]);
    const bar = screen.getByRole('alertdialog', { name: 'Place anyway' });
    expect(bar.textContent).toContain('Already across the level');
    fireEvent.click(screen.getByRole('button', { name: 'Place anyway' }));
    expect(sent(s, 'placeTrigger')).toMatchObject([{ op: 'atOrBelow', level: '3200' }]);
  });

  it('TP/SL opens over the page, not inside the row', () => {
    const { orders } = session();
    const { container } = render(
      <TpSl orders={orders} market={market} instrument={instrument} lots={10n} />,
    );
    fireEvent.click(screen.getByRole('button', { name: 'TP/SL XYZ-PERP position' }));
    const dialog = screen.getByRole('dialog', { name: 'TP/SL XYZ-PERP position' });
    expect(container.contains(dialog)).toBe(false);
    expect(dialog.style.position).toBe('fixed');
    expect(screen.getByText('Take profit')).toBeTruthy();
    expect(screen.getByText('Stop loss')).toBeTruthy();
  });

  it('the Stop tab asks before placing a stop already across its level', () => {
    const { orders, s } = session();
    render(<StopTab orders={orders} instrument={instrument} market={market} />);
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }));
    fireEvent.change(screen.getByLabelText('trigger source'), { target: { value: 'mark' } });
    fireEvent.change(screen.getByLabelText('trigger quantity'), { target: { value: '0.10' } });
    fireEvent.change(screen.getByLabelText('trigger price'), { target: { value: '1600' } });
    fireEvent.click(screen.getByRole('button', { name: /^Place stop market/ }));
    expect(sent(s, 'placeTrigger')).toEqual([]);
    fireEvent.click(screen.getByRole('button', { name: 'Place anyway' }));
    expect(sent(s, 'placeTrigger')).toHaveLength(1);
  });

  it('the Stop tab has visible labels and its own Place after its fields', () => {
    const { orders } = session();
    render(<StopTab orders={orders} instrument={instrument} market={market} />);
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }));
    for (const l of ['Type', 'Watches', 'Side', 'Trigger price', 'Quantity']) {
      expect(screen.getByText(l)).toBeTruthy();
    }
    const qty = screen.getByLabelText('trigger quantity');
    const place = screen.getByRole('button', { name: /^Place stop market/ });
    expect(qty.compareDocumentPosition(place) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

  it('an option triggers on its mark or last trade, not the index', () => {
    const option = { ...instrument, kind: 'Option' } as unknown as Instrument;
    expect(sourcesOf(option).map((x) => x.value)).toEqual(['last', 'mark']);
    expect(sourcesOf(instrument).map((x) => x.value)).toEqual(['last', 'mark', 'index']);
  });

  it('a refused trigger reads in plain words, named by what it does', () => {
    const { orders, s } = session();
    render(
      <>
        <StopTab orders={orders} instrument={instrument} market={market} />
        <OpenTriggers orders={orders} market={market} />
      </>,
    );
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }));
    fireEvent.change(screen.getByLabelText('trigger source'), { target: { value: 'mark' } });
    fireEvent.change(screen.getByLabelText('trigger price'), { target: { value: '1400' } });
    fireEvent.change(screen.getByLabelText('trigger quantity'), { target: { value: '0.10' } });
    fireEvent.click(screen.getByRole('button', { name: /^Place stop market/ }));
    const [m] = sent(s, 'placeTrigger');
    act(() => {
      s.emit({
        type: 'triggerRejected',
        acctSeq: '1',
        seq: '10',
        index: 0,
        t: '1',
        session: 3,
        replayed: false,
        reqRef: m?.['reqId'],
        reqSession: 3,
        clOrdId: m?.['clOrdId'],
        reason: 'notOwner',
      });
    });
    expect(screen.getByRole('status').textContent).toBe(
      'Rejected: it belongs to another order session',
    );
    const events = screen.getByRole('list', { name: 'trigger events' });
    expect(events.textContent).toBe(
      'XYZ-PERP sell, mark ≤ 1,400.00: refused, it belongs to another order session',
    );
  });

  it('lists the triggers a session close cancelled and places them again', () => {
    const { orders, s } = session();
    render(<LostTriggers orders={orders} market={market} />);
    act(() => {
      s.emit({
        type: 'accountSnapshot',
        id: 9,
        seq: '10',
        t: '1',
        orders: [],
        // A sell stop at 1400 (not crossed) and one at 1600 (the mark of 1500 is below it).
        triggers: [row, { ...row, triggerId: '5', clOrdId: '78', level: '3200' }],
        positions: [],
        collateral: null,
        liquidation: null,
      });
    });
    expect(screen.queryByLabelText('cancelled triggers')).toBeNull();
    act(() => {
      for (const [n, id] of [
        ['1', '4'],
        ['2', '5'],
      ] as const) {
        s.emit({
          type: 'triggerCancelled',
          acctSeq: n,
          seq: n === '1' ? '11' : '12',
          index: 0,
          t: '2',
          session: 3,
          replayed: false,
          reqRef: '0',
          reqSession: 0,
          triggerId: id,
          reason: 'sessionClosed',
        });
      }
    });
    const box = screen.getByLabelText('cancelled triggers');
    expect(box.textContent).toContain(
      '2 stops and TP/SL were cancelled when the order session closed',
    );
    expect(box.textContent).toContain('XYZ-PERP sell, mark ≤ 1,400.00');
    expect(box.textContent).toContain('XYZ-PERP sell, mark ≤ 1,600.00');
    expect(
      accountTimeline(orders, market).filter((e) => e.kind === 'Trigger cancelled'),
    ).toHaveLength(2);
    fireEvent.click(screen.getByRole('button', { name: 'Re-place' }));
    // One is already across: the confirm names it, and nothing is sent yet.
    expect(sent(s, 'placeTrigger')).toEqual([]);
    expect(screen.getByRole('alertdialog').textContent).toContain('mark ≤ 1,600.00');
    fireEvent.click(screen.getByRole('button', { name: 'Re-place anyway' }));
    const again = sent(s, 'placeTrigger');
    expect(again).toMatchObject([{ level: '2800' }, { level: '3200' }]);
    expect(again.map((m) => m['clOrdId'])).not.toContain('77');
    // Sent again: listed until the venue accepts each.
    expect(orders.account.lostTriggers().every((l) => l.sending)).toBe(true);
  });

  it('Enter in a Stop field places the stop, never the ticket order', () => {
    const { orders, s } = session();
    render(<TicketPanel orders={orders} instrument={instrument} />);
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }));
    const stop = screen.getByRole('form', { name: 'stop orders' });
    const ticket = screen.getByRole('form', { name: 'order ticket' });
    expect(ticket.contains(stop)).toBe(false);
    fireEvent.change(screen.getByLabelText('trigger price'), { target: { value: '1400' } });
    fireEvent.change(screen.getByLabelText('trigger quantity'), { target: { value: '0.10' } });
    for (const field of ['trigger price', 'trigger quantity']) {
      // Enter in a field submits its own form (the browser's implicit submit).
      expect(screen.getByLabelText<HTMLInputElement>(field).form).toBe(stop);
    }
    fireEvent.submit(stop);
    expect(sent(s, 'placeTrigger')).toHaveLength(1);
    expect(sent(s, 'newOrder')).toEqual([]);
  });

  it('a Stop error is announced on its field and goes when the field is edited', () => {
    const { orders } = session();
    render(<StopTab orders={orders} instrument={instrument} market={market} />);
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }));
    fireEvent.change(screen.getByLabelText('trigger price'), { target: { value: '1400.25' } });
    fireEvent.change(screen.getByLabelText('trigger quantity'), { target: { value: '0.10' } });
    // Said as it is typed, on its field, and nothing to press (QA N104).
    const place = screen.getByRole<HTMLButtonElement>('button', { name: /^Place stop market/ });
    expect(place.disabled).toBe(true);
    const level = screen.getByLabelText('trigger price');
    expect(level.getAttribute('aria-invalid')).toBe('true');
    expect(
      document.getElementById(level.getAttribute('aria-describedby') ?? '')?.textContent,
    ).toMatch(/^Trigger price must be a multiple of the tick/);
    fireEvent.change(screen.getByLabelText('trigger price'), { target: { value: '1400' } });
    expect(screen.queryByText(/multiple of the tick/)).toBeNull();
    expect(screen.getByLabelText('trigger price').getAttribute('aria-invalid')).toBeNull();
  });

  it('the Stop form says when a resting trigger fires or is cancelled', () => {
    const { orders, s } = session();
    render(<StopTab orders={orders} instrument={instrument} market={market} />);
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }));
    fireEvent.change(screen.getByLabelText('trigger price'), { target: { value: '1400' } });
    fireEvent.change(screen.getByLabelText('trigger quantity'), { target: { value: '0.10' } });
    fireEvent.submit(screen.getByRole('form', { name: 'stop orders' }));
    const [m] = sent(s, 'placeTrigger');
    act(() => {
      s.emit({
        type: 'triggerAccepted',
        acctSeq: '1',
        seq: '10',
        index: 0,
        t: '1',
        replayed: false,
        reqRef: m?.['reqId'],
        reqSession: 3,
        ...row,
        triggerId: '1',
        clOrdId: m?.['clOrdId'],
      });
      s.emit({
        type: 'openTrigger',
        seq: '10',
        t: '1',
        status: 'open',
        ...row,
        triggerId: '1',
        clOrdId: m?.['clOrdId'],
      });
    });
    expect(screen.getByRole('status').textContent).toBe('Trigger resting at the venue');
    act(() => {
      s.emit({
        type: 'openTrigger',
        seq: '11',
        t: '2',
        status: 'cancelled',
        ...row,
        triggerId: '1',
        clOrdId: m?.['clOrdId'],
      });
      s.emit({
        type: 'triggerCancelled',
        acctSeq: '2',
        seq: '11',
        index: 0,
        t: '2',
        session: 3,
        replayed: false,
        reqRef: '0',
        reqSession: 0,
        triggerId: '1',
        reason: 'sessionClosed',
      });
    });
    expect(screen.getByRole('status').textContent).toBe(
      'The trigger was cancelled when its order session closed',
    );
  });

  it('Tab stays inside the TP/SL dialog and Escape returns to its button', () => {
    const { orders } = session();
    render(<TpSl orders={orders} market={market} instrument={instrument} lots={10n} />);
    const opener = screen.getByRole('button', { name: 'TP/SL XYZ-PERP position' });
    fireEvent.click(opener);
    const dialog = screen.getByRole('dialog', { name: 'TP/SL XYZ-PERP position' });
    const place = screen.getByRole('button', { name: 'Place TP/SL' });
    const tp = screen.getByLabelText('take profit price');
    // A level set, so Place is on and in the loop (QA 78).
    fireEvent.change(tp, { target: { value: '1600' } });
    place.focus();
    fireEvent.keyDown(place, { key: 'Tab' });
    expect(document.activeElement).toBe(tp);
    fireEvent.keyDown(tp, { key: 'Tab', shiftKey: true });
    expect(document.activeElement).toBe(place);
    expect(dialog.contains(document.activeElement)).toBe(true);
    fireEvent.keyDown(document, { key: 'Escape' });
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(document.activeElement).toBe(opener);
  });

  it('the TP/SL dialog follows its button on a scroll', () => {
    const { orders } = session();
    render(<TpSl orders={orders} market={market} instrument={instrument} lots={10n} />);
    const opener = screen.getByRole('button', { name: 'TP/SL XYZ-PERP position' });
    let y = 100;
    opener.getBoundingClientRect = () =>
      ({ top: y, bottom: y + 20, left: 600, right: 640, width: 40, height: 20 }) as DOMRect;
    fireEvent.click(opener);
    const dialog = screen.getByRole('dialog', { name: 'TP/SL XYZ-PERP position' });
    expect(dialog.style.top).toBe('124px');
    y = 60;
    act(() => {
      window.dispatchEvent(new Event('scroll'));
    });
    expect(dialog.style.top).toBe('84px');
  });
});
