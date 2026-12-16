// @vitest-environment jsdom
// QA round 19 on v1.0.10. 78: Positions > TP/SL with Take profit and Stop
// loss both empty (Quantity 2) had Place TP/SL on; a click only said why
// afterwards. Place now waits until at least one level is set and right,
// and the reason, "Set a take profit or a stop loss", is said on the
// form's line under Place (kept when empty, so nothing moves) and as
// Place's title, in the row's popover and in the Stop tab's TP/SL form.
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import type { Instrument, MarketStore } from '../src/store/market';
import { tpSlLevelsProblem } from '../src/ui/fieldProblems';
import { StopTab } from '../src/ui/StopTab';
import { TpSl, tpSlTickets } from '../src/ui/TpSl';
import { definition, FakeNet, FakeTimers, type FakeSocket } from './fake';

afterEach(cleanup);
beforeEach(() => {
  localStorage.clear();
});

const EMPTY = 'Set a take profit or a stop loss';
const E = '1806048000000000000';
const welcome = {
  type: 'welcome',
  protocol: 1,
  feed: 1,
  heartbeatMs: 1000,
  account: 7,
  runId: 'r',
  cashDecimals: 6,
  xyzQuantum: '0.001',
};

/** XYZ-PERP (tick 0.01, lot 1, as live), an open order session and a long of 2. */
function trading(): { orders: OrdersClient; s: FakeSocket; market: MarketStore; perp: Instrument } {
  const net = new FakeNet();
  const options = { url: 'u', token: 't', socket: net.factory, timers: new FakeTimers() };
  const m = new MarketClient(options);
  const orders = new OrdersClient(options);
  m.start();
  orders.start();
  const ms = net.sockets[0];
  const s = net.sockets[1];
  if (ms === undefined || s === undefined) throw new Error('no sockets');
  act(() => {
    ms.open();
    ms.emit(welcome);
    m.watch('all');
    for (const x of ms.sent as { type: string; id: number }[])
      if (x.type === 'subscribe') ms.emit({ type: 'definitionsEnd', id: x.id, defSeq: '0' });
    ms.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1, { tick: '0.01', lot: '1' }));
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
    s.emit({ type: 'position', seq: '3', t: E, instrument: 42, lots: '2' });
  });
  const perp = m.store.instrument(42);
  if (perp === undefined) throw new Error('no instrument');
  return { orders, s, market: m.store, perp };
}

const placed = (s: FakeSocket) =>
  (s.sent as { type: string }[]).filter((x) => x.type === 'placeTrigger');
const lines = (root: Element) => [...root.querySelectorAll('[class*="fieldLine"]')];

/** Place, the form's line under it and the three fields, as the user finds them. */
function form(root: Element) {
  const place = screen.getByRole<HTMLButtonElement>('button', { name: 'Place TP/SL' });
  const line = place.nextElementSibling;
  if (line === null) throw new Error('no line under Place');
  return {
    place,
    line,
    tp: screen.getByLabelText<HTMLInputElement>('take profit price'),
    sl: screen.getByLabelText<HTMLInputElement>('stop loss price'),
    qty: screen.getByLabelText<HTMLInputElement>('TP/SL quantity'),
    all: () => lines(root),
  };
}

describe('78: TP/SL places nothing until a level is set', () => {
  it('the shared check: both levels blank (spaces too) is the reason; one level is enough', () => {
    expect(tpSlLevelsProblem('', '')).toBe(EMPTY);
    expect(tpSlLevelsProblem('  ', '\t')).toBe(EMPTY);
    expect(tpSlLevelsProblem('1100', '')).toBeNull();
    expect(tpSlLevelsProblem('', '950')).toBeNull();
    // A wrong level is its own field's problem, not this one.
    expect(tpSlLevelsProblem('abc', '')).toBeNull();
  });

  it('the pair says the same sentence for a quantity of 2 and no level', () => {
    const { perp } = trading();
    expect(tpSlTickets(perp, 2n, '', '', 'mark', '2')).toBe(EMPTY);
    expect(tpSlTickets(perp, 2n, ' ', ' ', 'mark')).toBe(EMPTY);
    // A wrong quantity is still said first, as before.
    expect(tpSlTickets(perp, 2n, '', '', 'mark', '3')).toBe(
      'Quantity must be at most the position (2)',
    );
    expect(tpSlTickets(perp, 2n, '', '950', 'mark', '2')).toMatchObject([
      { side: 'sell', qty: 2n, reduceOnly: true },
    ]);
  });

  it('the popover: Place is off with the reason on its line and title; one level turns it on', () => {
    const { orders, s, market, perp } = trading();
    render(<TpSl orders={orders} market={market} instrument={perp} lots={2n} />);
    fireEvent.click(screen.getByRole('button', { name: 'TP/SL XYZ-PERP position' }));
    const dialog = screen.getByRole('dialog', { name: 'TP/SL XYZ-PERP position' });
    const f = form(dialog);
    // As QA found it: both levels empty, Quantity 2.
    expect(f.qty.value).toBe('2');
    expect([f.tp.value, f.sl.value]).toEqual(['', '']);
    expect(f.place.disabled).toBe(true);
    expect(f.place.getAttribute('aria-disabled')).toBe('true');
    expect(f.place.title).toBe(EMPTY);
    expect(f.line.textContent).toBe(EMPTY);
    expect(f.line.getAttribute('title')).toBe(EMPTY);
    expect(f.place.getAttribute('aria-describedby')).toBe(f.line.id);
    // No field is marked wrong: nothing typed is wrong yet.
    expect([f.tp, f.sl, f.qty].map((x) => x.getAttribute('aria-invalid'))).toEqual([
      'false',
      'false',
      'false',
    ]);
    const kept = f.all();
    expect(kept).toHaveLength(4);
    expect(kept).toContain(f.line);
    // Enter in a field places nothing either.
    fireEvent.keyDown(f.qty, { key: 'Enter' });
    fireEvent.click(f.place);
    expect(placed(s)).toEqual([]);
    expect(screen.queryByText('Sent')).toBeNull();

    // One level, right: Place is on and the line goes quiet (the same element).
    fireEvent.change(f.sl, { target: { value: '950' } });
    expect(f.place.disabled).toBe(false);
    expect(f.place.title).toBe('');
    expect(f.place.getAttribute('aria-describedby')).toBeNull();
    expect(f.line.textContent).toBe('');
    expect(f.line.hasAttribute('title')).toBe(false);
    expect(f.all()).toEqual(kept);

    // A level that is wrong keeps Place off: its own line says why, and the
    // form's line says it whole with the field named (QA 39 N16).
    fireEvent.change(f.sl, { target: { value: '' } });
    fireEvent.change(f.tp, { target: { value: '-5.5e3' } });
    expect(f.place.disabled).toBe(true);
    expect(f.place.title).toBe('Take profit price is not a number');
    expect(f.line.textContent).toBe('Take profit price is not a number');

    // Spaces are no level.
    fireEvent.change(f.tp, { target: { value: '   ' } });
    expect(f.place.disabled).toBe(true);
    expect(f.line.textContent).toBe(EMPTY);
    expect(f.all()).toEqual(kept);

    fireEvent.change(f.tp, { target: { value: '1100' } });
    expect(f.place.disabled).toBe(false);
    fireEvent.click(f.place);
    expect(placed(s)).toHaveLength(1);
  });

  it("the Stop tab's TP/SL form has the same rule and line", () => {
    const { orders, s, market, perp } = trading();
    render(<StopTab orders={orders} instrument={perp} market={market} />);
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }));
    fireEvent.change(screen.getByLabelText('trigger type'), { target: { value: 'tpsl' } });
    const group = screen.getByRole('group', { name: 'TP/SL fields XYZ-PERP' });
    const f = form(group);
    expect(f.qty.value).toBe('2');
    expect(f.place.disabled).toBe(true);
    expect(f.place.title).toBe(EMPTY);
    expect(f.line.textContent).toBe(EMPTY);
    const kept = f.all();
    fireEvent.keyDown(f.tp, { key: 'Enter' });
    expect(placed(s)).toEqual([]);
    fireEvent.change(f.tp, { target: { value: '1100' } });
    expect(f.place.disabled).toBe(false);
    expect(f.line.textContent).toBe('');
    expect(f.all()).toEqual(kept);
    fireEvent.click(f.place);
    expect(placed(s)).toHaveLength(1);
  });
});
