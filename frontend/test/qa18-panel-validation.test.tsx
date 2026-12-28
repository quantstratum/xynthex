// @vitest-environment jsdom
// QA round 18 on v1.0.9. 76: a Modify refusal grew the account panel by a
// line (its tab bar went up 33 px at 1440 x 757), the panel's height
// followed the active tab's rows (the tab bar at y 509 on Open orders, 543
// on Positions), so tabs moved under the pointer and the chart above
// folded and unfolded its MACD pane. The panel now has one height (the
// layout's, or the summary line's while collapsed), its rows scroll inside,
// and a Modify's problem is said on a line kept under the row while it is
// edited. 77: the ticket, Modify and TP/SL validate the same way: each
// field is checked as it is typed with the ticket's checks and sentences,
// its problem on a fixed line, and the action waits while a field is wrong.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import type { Instrument, MarketStore } from '../src/store/market';
import { priceProblem, qtyProblem, qtyShapeProblem } from '../src/ui/fieldProblems';
import { StopTab, stopTicket } from '../src/ui/StopTab';
import { TpSl, tpSlPriceProblem, tpSlQtyProblem, tpSlTickets } from '../src/ui/TpSl';
import { AccountTabs, OpenOrders, TicketPanel, ticketProblems } from '../src/ui/Trading';
import { definition, FakeNet, FakeTimers, type FakeSocket } from './fake';

afterEach(cleanup);
beforeEach(() => {
  localStorage.clear();
});

const css = (f: string) => readFileSync(join(process.cwd(), 'src/ui', f), 'utf8');
/** The body of the first rule for `selector` after `from` (a media query's text, say). */
const ruleAfter = (s: string, from: string, selector: string) => {
  const start = from === '' ? 0 : s.indexOf(from);
  expect(start, from).toBeGreaterThanOrEqual(0);
  const rest = s.slice(start);
  const at = rest.indexOf(`${selector} {`);
  expect(at, selector).toBeGreaterThanOrEqual(0);
  return rest.slice(at + selector.length + 2, rest.indexOf('}', at));
};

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

/** A market with XYZ-PERP (tick 0.01, lot 1, as live) and an open order session. */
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
  });
  const perp = m.store.instrument(42);
  if (perp === undefined) throw new Error('no instrument');
  return { orders, s, market: m.store, perp };
}

const openOrder = {
  type: 'openOrder',
  seq: '10',
  t: E,
  orderId: '13671',
  clOrdId: '2',
  session: 3,
  instrument: 42,
  side: 'sell',
  price: '99000',
  leaves: '1',
  cumQty: '0',
  status: 'new',
};
const describedText = (el: HTMLElement) =>
  document.getElementById(el.getAttribute('aria-describedby') ?? '')?.textContent ?? null;

describe('76: the account panel keeps one height whatever it shows', () => {
  it('compact: a fixed height, not its rows (no 45vh cap on a content height); collapsed, its summary', () => {
    const app = css('App.module.css');
    const compact = ruleAfter(app, '@media (max-width: 1563px)', '  .accountPanel');
    expect(compact).toMatch(/flex: none;/);
    expect(compact).toMatch(/\bheight: clamp\(/);
    expect(compact).not.toMatch(/max-height: 45vh/);
    expect(
      ruleAfter(app, '@media (max-width: 1563px)', '  .accountPanel:has(> [data-collapsed])'),
    ).toMatch(/height: auto;/);
    // Wide: the rest of the column from a zero basis, never its rows' height.
    expect(ruleAfter(app, '', '.accountPanel')).toMatch(/flex: 1 1 0;/);
    // Under 760 px the page scrolls and the panel takes its rows' height.
    expect(
      ruleAfter(
        app,
        '@media (width < 760px), screen and (height < 640px)',
        '  .tradeMain > :nth-child(1) > .accountPanel',
      ),
    ).toMatch(/height: auto;/);
    // The section fills it and its body scrolls inside.
    const trading = css('Trading.module.css');
    expect(ruleAfter(trading, '', '.account')).toMatch(/height: 100%;/);
    expect(ruleAfter(trading, '', '.accountBody')).toMatch(/overflow: auto;/);
  });

  it('collapsed is marked for the layout; Close all opens the panel, never a bar under the summary', () => {
    const { orders, s, market } = trading();
    act(() => {
      s.emit({ type: 'position', seq: '3', t: E, instrument: 42, lots: '2' });
    });
    render(<AccountTabs orders={orders} market={market} selected={42} collapsible />);
    const section = screen.getByRole('region', { name: 'account' });
    expect(section.hasAttribute('data-collapsed')).toBe(true);
    fireEvent.click(screen.getByRole('button', { name: 'Close all' }));
    expect(section.hasAttribute('data-collapsed')).toBe(false);
    expect(screen.queryByRole('group', { name: 'account summary' })).toBeNull();
    expect(screen.getByText(/Close 1 position at market/)).toBeTruthy();
    // Collapse puts the question away with the rows.
    fireEvent.click(screen.getByRole('button', { name: /^Collapse/ }));
    expect(section.hasAttribute('data-collapsed')).toBe(true);
    expect(screen.queryByText(/Close 1 position at market/)).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: /^Expand/ }));
    expect(screen.queryByText(/Close 1 position at market/)).toBeNull();
  });

  it("a Modify's problem is on a line kept under the row while it is edited: no row comes or goes", () => {
    const { orders, s, market } = trading();
    act(() => {
      s.emit(openOrder);
    });
    render(<OpenOrders orders={orders} market={market} />);
    const rows = () => [...document.querySelectorAll('tbody tr')];
    expect(rows()).toHaveLength(1);
    fireEvent.click(screen.getByLabelText('modify 13671'));
    // The line comes with the editor, empty while both fields are right.
    expect(rows()).toHaveLength(2);
    const line = rows()[1];
    expect(line?.textContent.trim()).toBe('');
    expect(line?.querySelector('[class*="editLine"]')).not.toBeNull();
    const qty = screen.getByLabelText('new quantity 13671');
    fireEvent.change(qty, { target: { value: '1.5' } });
    // The same row says it: nothing added under the order, no "Refused:".
    expect(rows()).toHaveLength(2);
    expect(rows()[1]).toBe(line);
    expect(line?.textContent).toMatch(/Quantity must be a multiple of the lot 1/);
    expect(line?.textContent).not.toMatch(/Refused/);
    fireEvent.keyDown(qty, { key: 'Enter' });
    expect(rows()).toHaveLength(2);
    expect(rows()[1]).toBe(line);
    fireEvent.click(screen.getByRole('button', { name: 'Keep' }));
    expect(rows()).toHaveLength(1);
  });

  it('the line is one line high whatever it says; a wrong cell has the red border', () => {
    const trading = css('Trading.module.css');
    const line = ruleAfter(trading, '', '.editLine');
    expect(line).toMatch(/\bheight: 16px;/);
    expect(line).toMatch(/white-space: nowrap;/);
    expect(line).toMatch(/overflow: hidden;/);
    expect(ruleAfter(trading, '', ".cellInput[aria-invalid='true']")).toMatch(
      /border-color: var\(--status-error\);/,
    );
  });
});

describe('77: every order form validates as the ticket does', () => {
  it('Modify marks a field as it is typed, with the ticket sentence, and Save waits', () => {
    const { orders, s, market } = trading();
    act(() => {
      s.emit(openOrder);
    });
    render(<OpenOrders orders={orders} market={market} />);
    fireEvent.click(screen.getByLabelText('modify 13671'));
    const qty = screen.getByLabelText('new quantity 13671');
    const price = screen.getByLabelText('new price 13671');
    const save = screen.getByLabelText<HTMLButtonElement>('save 13671');
    expect(qty.getAttribute('aria-invalid')).toBe('false');
    expect(save.disabled).toBe(false);
    const before = s.sent.length;
    // Before any Save: marked, said, and Save off with the reason.
    fireEvent.change(qty, { target: { value: '1.5' } });
    expect(qty.getAttribute('aria-invalid')).toBe('true');
    expect(describedText(qty)).toBe('Quantity must be a multiple of the lot 1');
    expect(save.disabled).toBe(true);
    expect(save.title).toBe('Quantity must be a multiple of the lot 1');
    fireEvent.keyDown(qty, { key: 'Enter' });
    expect(s.sent.length).toBe(before);
    // One sentence per wrong field.
    fireEvent.change(price, { target: { value: '-5.5e3' } });
    expect(price.getAttribute('aria-invalid')).toBe('true');
    expect(describedText(price)).toBe('Price is not a number');
    expect(describedText(qty)).toBe('Quantity must be a multiple of the lot 1');
    // A blank field is a prompt, not marked; Save still waits.
    fireEvent.change(price, { target: { value: '' } });
    fireEvent.change(qty, { target: { value: '2' } });
    expect(price.getAttribute('aria-invalid')).toBe('false');
    expect(save.disabled).toBe(true);
    expect(save.title).toBe('Enter a price');
    fireEvent.change(price, { target: { value: '1,000.50' } });
    expect(save.disabled).toBe(false);
    fireEvent.click(save);
    expect(s.sent.length).toBe(before + 1);
    expect(s.sent.at(-1)).toMatchObject({ price: '100050', qty: '2' });
  });

  it('TP/SL: each field has its line, every one marked and said as typed; Place waits', () => {
    const { orders, market, perp } = trading();
    render(<TpSl orders={orders} market={market} instrument={perp} lots={1000n} />);
    fireEvent.click(screen.getByRole('button', { name: 'TP/SL XYZ-PERP position' }));
    const dialog = screen.getByRole('dialog', { name: 'TP/SL XYZ-PERP position' });
    const lines = () => [...dialog.querySelectorAll('[class*="fieldLine"]')];
    // Three field lines from the start, empty: nothing moves when one
    // speaks; the form's line under Place asks for a level (QA 78).
    expect(lines().map((l) => l.textContent)).toEqual([
      '',
      '',
      '',
      'Set a take profit or a stop loss',
    ]);
    const tp = screen.getByLabelText('take profit price');
    const sl = screen.getByLabelText('stop loss price');
    const qty = screen.getByLabelText('TP/SL quantity');
    const place = screen.getByRole<HTMLButtonElement>('button', { name: 'Place TP/SL' });
    expect(place.disabled).toBe(true);
    fireEvent.change(sl, { target: { value: '-5.5e3' } });
    expect(sl.getAttribute('aria-invalid')).toBe('true');
    expect(describedText(sl)).toBe('Price is not a number');
    expect(place.disabled).toBe(true);
    // Why Place waits, the field named, on its title and its line (QA 39 N16).
    expect(place.title).toBe('Stop loss price is not a number');
    fireEvent.change(tp, { target: { value: '1000.005' } });
    expect(describedText(tp)).toBe('Price must be a multiple of the tick 0.01');
    fireEvent.change(qty, { target: { value: '1.5' } });
    expect(describedText(qty)).toBe('Quantity must be a multiple of the lot 1');
    expect(lines().map((l) => l.textContent)).toEqual([
      'Price must be a multiple of the tick 0.01',
      'Price is not a number',
      'Quantity must be a multiple of the lot 1',
      'Take profit price must be a multiple of the tick 0.01',
    ]);
    fireEvent.change(tp, { target: { value: '1,100' } });
    fireEvent.change(sl, { target: { value: '950' } });
    fireEvent.change(qty, { target: { value: '2' } });
    expect([tp, sl, qty].map((x) => x.getAttribute('aria-invalid'))).toEqual([
      'false',
      'false',
      'false',
    ]);
    expect(lines().map((l) => l.textContent)).toEqual(['', '', '', '']);
    expect(place.disabled).toBe(false);
  });

  it('the same text gets the same sentence in the ticket, Modify and TP/SL', () => {
    const { perp } = trading();
    for (const text of ['-5.5e3', '1.000,50', 'abc', '0', '-1', '1000.005', '1,0.5']) {
      const ticket = ticketProblems(perp, 'limit', text, '1').price;
      expect(ticket, text).not.toBeNull();
      expect(priceProblem(perp, text), text).toBe(ticket);
      expect(tpSlPriceProblem(perp, text), text).toBe(ticket);
    }
    for (const text of ['1.5', '-5.5e3', 'abc', '0', '-2', '1,5']) {
      const ticket = ticketProblems(perp, 'limit', '990', text).qty;
      expect(ticket, text).not.toBeNull();
      expect(qtyShapeProblem(perp, text), text).toBe(ticket);
      expect(qtyProblem(perp, text, null), text).toBe(ticket);
      expect(tpSlQtyProblem(perp, 1000n, text), text).toBe(ticket);
    }
    // A blank TP or SL is no leg; a refused leg uses the ticket sentence too.
    expect(tpSlPriceProblem(perp, '  ')).toBeNull();
    expect(tpSlTickets(perp, 10n, '', '-5.5e3', 'mark')).toBe('Price is not a number');
  });

  it('a quantity of more lots than the wire carries says the size limits, not the lot', () => {
    const { perp } = trading();
    const range = ticketProblems(perp, 'limit', '990', (perp.maxQty + 1n).toString()).qty;
    expect(range).toMatch(/^Quantity must be between /);
    const huge = '99999999999999999999';
    expect(ticketProblems(perp, 'limit', '990', huge).qty).toBe(range);
    expect(tpSlQtyProblem(perp, 1000n, huge)).toBe(range);
    const stop = {
      kind: 'stopMarket',
      side: 'sell',
      source: 'mark',
      level: '990',
      price: '',
      tif: 'gtc',
      reduceOnly: false,
    } as const;
    expect(stopTicket(perp, { ...stop, qty: huge })).toBe(range);
    // The Stop tab says what the ticket says of the same text (QA N51).
    for (const text of ['', '0', '-1', '1e2', 'abc', '1.5']) {
      const said = ticketProblems(perp, 'limit', '990', text).qty;
      expect(said, text).not.toBeNull();
      expect(stopTicket(perp, { ...stop, qty: text }), text).toBe(said);
    }
    // Off the lot is still off the lot, however large.
    expect(qtyShapeProblem(perp, `${huge}.5`)).toBe('Quantity must be a multiple of the lot 1');
  });

  it("the ticket keeps its fields' problem lines, empty while they are right", () => {
    const { orders, perp, market } = trading();
    render(<TicketPanel orders={orders} instrument={perp} market={market} />);
    const price = screen.getByLabelText('price');
    const qty = screen.getByLabelText('quantity');
    const lines = () => [...document.querySelectorAll('[class*="fieldLine"]')];
    fireEvent.change(price, { target: { value: '990' } });
    fireEvent.change(qty, { target: { value: '1' } });
    const kept = lines();
    expect(kept).toHaveLength(2);
    expect(kept.map((l) => l.textContent)).toEqual(['', '']);
    fireEvent.change(qty, { target: { value: '1.5' } });
    fireEvent.change(price, { target: { value: '-5.5e3' } });
    // The same elements say it: nothing mounted that would push the rest down.
    expect(lines()).toEqual(kept);
    expect(describedText(qty)).toBe('Quantity must be a multiple of the lot 1');
    expect(kept.map((l) => l.textContent)).toEqual([
      'Price is not a number',
      'Quantity must be a multiple of the lot 1',
    ]);
    const line = ruleAfter(css('ui.module.css'), '', '.fieldLine');
    expect(line).toMatch(/\bheight: 14px;/);
    expect(line).toMatch(/white-space: nowrap;/);
  });

  it('the Stop tab sets Take profit and Stop loss side by side (its lines keep the form in the ticket)', () => {
    const { orders, s, market, perp } = trading();
    act(() => {
      s.emit({ type: 'position', seq: '3', t: E, instrument: 42, lots: '2' });
    });
    render(<StopTab orders={orders} instrument={perp} market={market} />);
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }));
    fireEvent.change(screen.getByLabelText('trigger type'), { target: { value: 'tpsl' } });
    const tp = screen.getByLabelText('take profit price');
    const sl = screen.getByLabelText('stop loss price');
    const row = tp.closest('[class*="fieldRow"]');
    expect(row).not.toBeNull();
    expect(row?.contains(sl)).toBe(true);
    expect(row?.contains(screen.getByLabelText('TP/SL quantity'))).toBe(false);
  });
});

describe('an iceberg order in Open orders (QA N157, T16)', () => {
  it('says what it shows only while a part is hidden, and holds a change at a hundred times it', () => {
    const { orders, s, market } = trading();
    act(() => {
      s.emit({ ...openOrder, leaves: '2', displayQty: '3' });
    });
    const { unmount } = render(<OpenOrders orders={orders} market={market} />);
    expect(screen.queryByText(/shows/)).toBeNull();
    unmount();
    act(() => {
      s.emit({ ...openOrder, seq: '11', orderId: '13672', leaves: '5', displayQty: '3' });
    });
    render(<OpenOrders orders={orders} market={market} />);
    expect(screen.getAllByText(/shows 3/)).toHaveLength(1);
    fireEvent.click(screen.getByRole('button', { name: 'modify 13672' }));
    const qty = screen.getByLabelText('new quantity 13672');
    fireEvent.change(qty, { target: { value: '301' } });
    expect(qty.getAttribute('aria-invalid')).toBe('true');
    expect(describedText(qty)).toBe(
      'This order shows 3 at a time, so its quantity can be at most 300.',
    );
    fireEvent.change(qty, { target: { value: '2' } });
    expect(qty.getAttribute('aria-invalid')).toBe('false');
  });
});
