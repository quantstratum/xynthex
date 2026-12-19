// @vitest-environment jsdom
// QA batch 4 and 5: sizes in XYZ on every instrument, a stop form and a
// ticket whose submit never moves, one colour rule for PnL, header titles as
// on screen, and the account tab bar on one row.
import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import type { Instrument, MarketStore } from '../src/store/market';
import { exact, MONEY_DECIMALS, publishedFromWire, shownSign } from '../src/units';
import { underlyingStep } from '../src/ui/contract';
import { Ladder } from '../src/ui/Ladder';
import { TopBar } from '../src/ui/Shell';
import { StopTab } from '../src/ui/StopTab';
import { Tape } from '../src/ui/Tape';
import { signTone } from '../src/ui/tone';
import { TicketPanel } from '../src/ui/Trading';
import ui from '../src/ui/ui.module.css';
import { definition, FakeNet, FakeTimers, released } from './fake';

afterEach(cleanup);

const css = (f: string) => readFileSync(join(process.cwd(), 'src/ui', f), 'utf8');
const rule = (text: string, selector: string) =>
  new RegExp(`(^|\\n)${selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')} \\{([^}]*)\\}`).exec(
    text,
  )?.[2] ?? '';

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

/** A market stream with the live future: contracts of 0.01 XYZ, a lot of one contract. */
function future() {
  const net = new FakeNet();
  const options = { url: 'u', token: 't', socket: net.factory, timers: new FakeTimers() };
  const market = new MarketClient(options);
  const orders = new OrdersClient(options);
  market.start();
  const ms = net.last();
  orders.start();
  const os = net.last();
  ms.open();
  ms.emit(welcome);
  ms.emit(
    definition(43, 'XYZ-20270108', 'Future', 1, {
      tick: '0.01',
      lot: '1',
      contractSize: '0.01',
      maxQty: '100000',
    }),
  );
  market.watchInstrument(43);
  ms.emit({
    type: 'bookSnapshot',
    ...released(2),
    instrument: 43,
    instSeq: '1',
    part: 0,
    lastPart: true,
    levels: [
      { side: 'bid', price: '99600', qty: '250' },
      { side: 'ask', price: '99700', qty: '180' },
    ],
  });
  ms.emit({
    type: 'trade',
    ...released(3),
    instrument: 43,
    instSeq: '2',
    eventT: '1806048000000000000',
    tradeId: '1',
    price: '99650',
    qty: '250',
    takerSide: 'bid',
  });
  ms.emit({
    type: 'mark',
    ...released(4),
    instrument: 43,
    instSeq: '3',
    eventT: '4',
    value: '996.548502',
  });
  return { market, orders, ms, os };
}

describe('22: sizes in XYZ on every instrument', () => {
  it('one lot in the underlying is lot x contract size', () => {
    const p = (s: string) => publishedFromWire(s);
    expect(underlyingStep({ lot: p('1'), contractSize: p('0.01') })).toBe('0.01');
    expect(underlyingStep({ lot: p('0.01'), contractSize: p('1') })).toBe('0.01');
    expect(underlyingStep({ lot: p('0.1'), contractSize: p('0.1') })).toBe('0.01');
  });

  it("the future's book reads 250 contracts as 2.50 XYZ, with XYZ in its heads", () => {
    const { market } = future();
    const { container } = render(<Ladder store={market.store} id={43} />);
    const visible = [
      ...(container.querySelector('table[aria-hidden]')?.querySelectorAll('th') ?? []),
    ].map((h) => h.textContent.trim());
    expect(visible).toEqual(['Price USDC', 'Size XYZ', 'Total XYZ']);
    const bids = screen.getByRole('table', { name: 'Bids (buy orders)' });
    expect(within(bids).getAllByRole('columnheader')[1]?.textContent).toBe('Size XYZ');
    expect(
      within(bids)
        .getAllByRole('cell')
        .map((c) => c.textContent),
    ).toEqual(['996.00', '2.50', '2.50']);
    // The ticket still counts contracts: the title says how one reads.
    expect(within(bids).getAllByRole('columnheader')[1]?.title).toBe(
      'In XYZ; on the ticket Quantity counts contracts: 1 = 0.01 XYZ',
    );
  });

  it("the tape's Qty is in XYZ too, with the unit in its head", () => {
    const { market } = future();
    render(<Tape store={market.store} id={43} />);
    const heads = screen.getAllByRole('columnheader').map((h) => h.textContent);
    expect(heads).toEqual(['Price USDC', 'Qty XYZ', 'Sim time']);
    expect(screen.getAllByRole('row')[1]?.textContent).toContain('2.50');
  });

  it('the ticket keeps its quantity in contracts, with the hint', () => {
    const { market, orders, os } = future();
    os.open();
    os.emit(welcome);
    const i = market.store.instrument(43) as Instrument;
    render(<TicketPanel orders={orders} instrument={i} market={market.store} />);
    expect(screen.getByText('1 = 0.01 XYZ')).toBeTruthy();
  });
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

/** A mark of 1500: a buy stop at 1000 is already across its level. */
const stopMarket = {
  instrument: () => perp,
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
  return { orders, s };
}

function openStop() {
  const { orders, s } = session();
  render(<StopTab orders={orders} instrument={perp} market={stopMarket} />);
  fireEvent.click(screen.getByRole('button', { name: 'Stop' }));
  fireEvent.change(screen.getByLabelText('trigger source'), { target: { value: 'mark' } });
  fireEvent.change(screen.getByLabelText('trigger side'), { target: { value: 'buy' } });
  fireEvent.change(screen.getByLabelText('trigger price'), { target: { value: '1000' } });
  return { orders, s };
}

describe('23: the submit never moves and stays in view', () => {
  it('the stop preview and its warning come after Place, which sits in the sticky bar', () => {
    openStop();
    const place = screen.getByRole('button', { name: 'Place stop market' });
    fireEvent.change(screen.getByLabelText('trigger quantity'), { target: { value: '0.01' } });
    const preview = screen.getByRole('group', { name: 'trigger preview' });
    expect(preview.textContent).toMatch(/Already across the level/);
    // Following Place in the document: the lines are added under the button.
    expect(place.compareDocumentPosition(preview) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(place.parentElement?.className).toContain(ui.stickySubmit);
    expect(preview.parentElement?.className).toContain(ui.submitNotes);
  });

  it('an empty trigger price: the problem is said under Place, in the kept height', () => {
    openStop();
    fireEvent.change(screen.getByLabelText('trigger price'), { target: { value: '' } });
    fireEvent.change(screen.getByLabelText('trigger quantity'), { target: { value: '0.01' } });
    const place = screen.getByRole('button', { name: 'Place stop market' });
    fireEvent.click(place);
    const alert = screen.getByRole('alert');
    expect(alert.textContent).toMatch(/^Trigger price/);
    expect(alert.parentElement?.className).toContain(ui.submitNotes);
    expect(place.compareDocumentPosition(alert) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

  it('the kit holds the rules: a sticky submit and a kept height under it', () => {
    const kit = css('ui.module.css');
    expect(rule(kit, '.stickySubmit')).toMatch(/position: sticky;[^]*bottom: 0;/);
    expect(rule(kit, '.stickySubmit')).toMatch(/background: var\(--bg-panel\);/);
    expect(rule(kit, '.submitNotes')).toMatch(/min-height: 32px;/);
    // One line of its own height (QA 64): a warning with its icon moves nothing.
    expect(rule(css('Trading.module.css'), '.sendNote')).toMatch(/\sheight: 14px;/);
  });

  it('the ticket: Send and why it cannot send yet share the sticky bar; the line stays when empty', () => {
    const { orders } = session();
    render(<TicketPanel orders={orders} instrument={perp} />);
    const send = screen.getByRole('button', { name: /^Buy XYZ-PERP/ });
    const bar = send.parentElement as HTMLElement;
    expect(bar.className).toContain(ui.stickySubmit);
    expect(within(bar).getByText(/^Enter a /)).toBeTruthy();
    fireEvent.change(screen.getByLabelText('price'), { target: { value: '1500' } });
    fireEvent.change(screen.getByLabelText('quantity'), { target: { value: '0.01' } });
    // Sendable: the line is empty but still there, so Send keeps its place.
    const note = bar.lastElementChild as HTMLElement;
    expect(note.tagName).toBe('P');
    expect(note.textContent).toBe('');
  });

  it('33: a busy session says why in the same bar, over the button that answers it', () => {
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
    s.emit(welcome);
    orders.openSession('off');
    s.emit({ type: 'error', reason: 'SessionLimit', id: 2 });
    render(<TicketPanel orders={orders} instrument={perp} />);
    const busy = screen.getByRole('status', { name: 'session busy' });
    // The orders socket was reset: the bar's button is Reconnecting until it is back.
    const button = screen.getByRole('button', { name: 'Reconnecting…' });
    const bar = button.parentElement as HTMLElement;
    expect(bar.className).toContain(ui.stickySubmit);
    expect(bar.contains(busy)).toBe(true);
    expect(within(bar).getByRole('button', { name: 'Take over session' })).toBeTruthy();
  });

  it('35: the open button says what it does, without "taped"', () => {
    const { orders } = (() => {
      const net = new FakeNet();
      const o = new OrdersClient({
        url: 'u',
        token: 't',
        socket: net.factory,
        timers: new FakeTimers(),
      });
      o.start();
      net.last().open();
      net.last().emit(welcome);
      return { orders: o };
    })();
    render(<TicketPanel orders={orders} instrument={perp} />);
    const open = screen.getByRole('button', { name: 'Open order session' });
    expect(open.title).toBe('Open order session: one per connection');
  });
});

describe('24: the stop form draws its selects as the kit does', () => {
  it("every select is in a kit select box; Reduce only is one line on the select's row", () => {
    openStop();
    for (const name of ['trigger type', 'trigger source', 'trigger side']) {
      expect(screen.getByLabelText(name).parentElement?.className).toContain(ui.selectBox);
    }
    const reduce = screen.getByLabelText('reduce only').closest('label') as HTMLElement;
    expect(reduce.className).toContain(ui.fieldCheck);
    expect(reduce.textContent).toBe('Reduce only');
    expect(reduce.parentElement?.className).toContain(ui.fieldRow);
    const kit = css('ui.module.css');
    expect(rule(kit, '.fieldCheck')).toMatch(/white-space: nowrap;/);
    expect(rule(kit, '.selectBox select')).toMatch(/appearance: none;/);
    expect(rule(kit, '.fieldRow')).toMatch(/align-items: flex-end;/);
  });
});

describe('25: the stop confirm says what each answer does', () => {
  it('Edit trigger has the focus, Escape gives it back to Place, the click goes to the level', () => {
    openStop();
    fireEvent.change(screen.getByLabelText('trigger quantity'), { target: { value: '0.01' } });
    const place = screen.getByRole('button', { name: 'Place stop market' });
    place.focus();
    fireEvent.click(place);
    const bar = screen.getByRole('alertdialog', { name: 'Place stop market anyway' });
    expect(
      within(bar)
        .getAllByRole('button')
        .map((b) => b.textContent),
    ).toEqual(['Edit trigger', 'Place anyway']);
    expect(document.activeElement?.textContent).toBe('Edit trigger');
    fireEvent.keyDown(bar, { key: 'Escape' });
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(document.activeElement).toBe(place);
    fireEvent.click(place);
    fireEvent.click(screen.getByRole('button', { name: 'Edit trigger' }));
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(document.activeElement).toBe(screen.getByLabelText('trigger price'));
  });

  it('Place anyway sends the trigger', () => {
    const { s } = openStop();
    fireEvent.change(screen.getByLabelText('trigger quantity'), { target: { value: '0.01' } });
    fireEvent.click(screen.getByRole('button', { name: 'Place stop market' }));
    const before = s.sent.length;
    fireEvent.click(screen.getByRole('button', { name: 'Place anyway' }));
    expect((s.sent.slice(before) as { type: string }[]).map((m) => m.type)).toEqual([
      'placeTrigger',
    ]);
  });
});

describe("26: a figure's colour comes from its value as shown", () => {
  const money = (t: string) => exact(publishedFromWire(t));
  it('a loss under half a cent shows 0.00 and is neither red nor green', () => {
    expect(shownSign(money('-0.000004'), MONEY_DECIMALS)).toBe(0);
    expect(shownSign(money('-0.005'), MONEY_DECIMALS)).toBe(0); // half to even: 0.00
    expect(shownSign(money('-0.015'), MONEY_DECIMALS)).toBe(-1);
    expect(shownSign(money('0.01'), MONEY_DECIMALS)).toBe(1);
    expect(shownSign(money('0'), MONEY_DECIMALS)).toBe(0);
  });
  it('negative sell, positive buy, zero secondary', () => {
    expect(signTone(-1)).toBe(ui.sell);
    expect(signTone(1)).toBe(ui.buy);
    expect(signTone(0)).toBe(ui.secondary);
  });
  it('every PnL cell goes through the rule (no colour from the raw sign)', () => {
    const trading = readFileSync(join(process.cwd(), 'src/ui/Trading.tsx'), 'utf8');
    const portfolio = readFileSync(join(process.cwd(), 'src/ui/Portfolio.tsx'), 'utf8');
    expect(trading).not.toMatch(/exactSign\(e\) > 0 \? ui\.buy/);
    expect(portfolio).not.toMatch(/delta >= 0n \? ui\.buy/);
    expect(trading.match(/tone\([a-zA-Z.]+, (cash|MONEY_DECIMALS)\)/g)?.length).toBe(7);
  });
});

describe('27: the header titles read as the screen', () => {
  it("Mark and Index at the tick's decimals, Funding as shown", () => {
    const { market, orders, ms } = future();
    ms.emit({
      type: 'refSnapshot',
      ...released(5),
      refSeq: '1',
      index: { eventT: '5', value: '996.4123456', stale: false },
      forwards: [],
      fixings: [],
    });
    market.watch('reference');
    act(() => {
      render(
        <TopBar
          market={market}
          orders={orders}
          selected={43}
          onSelect={() => undefined}
          phase="live"
        />,
      );
    });
    expect(screen.getByTitle('Mark 996.55')).toBeTruthy();
    expect(screen.queryByTitle(/996\.548502/)).toBeNull();
    expect(screen.queryByTitle(/996\.4123456/)).toBeNull();
  });
});

describe('32: the account tab bar keeps one row', () => {
  it('no wrap at any width: the tabs that do not fit leave the row, the actions stay at the right', () => {
    const t = css('Trading.module.css');
    expect(t).not.toMatch(/\.tabGroup \{\s*flex-wrap: wrap;/);
    expect(rule(t, '.account > .accountBar')).toMatch(/flex-wrap: nowrap;/);
    // QA 61: whole tabs only, the rest in the "+N" menu (no sideways scroll).
    expect(rule(t, '.accountTabs')).toMatch(/overflow: hidden;/);
    expect(rule(t, '.accountActions')).toMatch(/white-space: nowrap;/);
  });
});
