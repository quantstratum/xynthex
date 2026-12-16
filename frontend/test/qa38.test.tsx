// @vitest-environment jsdom
// QA batch 38: the Positions columns fit the Trade screen's account panel
// at 1054 x 771 (N12), and the ticket is the user's own again after a
// position's Close is sent, quantity included (N13).
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import type { Instrument, MarketStore } from '../src/store/market';
import { publishedFromWire } from '../src/units';
import { Positions, TicketPanel } from '../src/ui/Trading';
import { definition, FakeNet, FakeTimers, SEND } from './fake';

afterEach(cleanup);

const css = (f: string) => readFileSync(join(process.cwd(), 'src/ui', f), 'utf8');
/** A stylesheet without its comments. */
const rules = (f: string) => css(f).replace(/\/\*[\s\S]*?\*\//g, '');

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

/** A market and an orders client with an open order session, long 2.00 XYZ-PERP. */
function trading() {
  const net = new FakeNet();
  const timers = new FakeTimers();
  const options = { url: 'u', token: 't', socket: net.factory, timers };
  const market = new MarketClient(options);
  const orders = new OrdersClient(options);
  market.start();
  const ms = net.last();
  orders.start();
  const os = net.last();
  ms.open();
  ms.emit(welcome);
  ms.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
  os.open();
  os.emit(welcome);
  orders.openSession('on');
  os.emit({
    type: 'sessionInfo',
    session: 3,
    account: 7,
    cod: 'on',
    cashDecimals: 6,
    xyzQuantum: '0.001',
  });
  os.emit({
    type: 'accountSnapshot',
    id: 1,
    seq: '9',
    t: '1',
    orders: [],
    positions: [{ instrument: 42, lots: '200' }],
    collateral: null,
    liquidation: null,
  });
  return { market, orders, os };
}

/** A market store stand-in with the one instrument and its mark. */
const fakeMarket = {
  instrument: (id: number) => (id === 42 ? instrument : undefined),
  instrumentList: () => [instrument],
  top: () => null,
  trades: () => [],
  mark: () => publishedFromWire('1510'),
  connectionState: () => 'open',
  subscribe: () => () => undefined,
  version: () => 0,
} as unknown as MarketStore;

/**
 * The Positions columns at their narrowest, in px, as Chromium lays them
 * out (Geist Mono 12 px; measured headless at 1054 x 771 on the Trade
 * screen, QA's row: XYZ-PERP long 2.00, rPnL net -0.01): instrument,
 * side, size, avg entry, mark, notional, uPnL, rPnL net, TP/SL | Close.
 * With 8 px cells and buttons they were 692 px; the panel is 670.
 */
const NARROWEST = [90, 51, 41, 73, 70, 70, 70, 67, 119] as const;
/** The Trade screen's account panel at 1054 x 771, in px. */
const PANEL_1054 = 670;

describe('N12: the Positions columns fit the account panel at 1054 x 771', () => {
  it('every column fits beside the sticky action column, with no overlap', () => {
    const sum = NARROWEST.reduce((a, b) => a + b, 0);
    // The sticky column starts where the table's other columns end: it
    // covers none of them while the table is no wider than its panel.
    expect(sum).toBeLessThanOrEqual(PANEL_1054);
    // Room for a wider figure or a font that lays out a little wider (QA's
    // browser had the old table 8 px wider than the headless one).
    expect(PANEL_1054 - sum).toBeGreaterThanOrEqual(16);
  });

  it('both layouts: the compact table, the action column last and sticky', () => {
    const { orders } = trading();
    for (const wide of [false, true]) {
      const { unmount } = render(
        <Positions orders={orders} market={fakeMarket} onClose={() => {}} wide={wide} />,
      );
      const table = screen.getByRole('table');
      expect(table.className).toMatch(/positionsTable/);
      for (const row of table.querySelectorAll('tr')) {
        const last = row.lastElementChild;
        expect(last?.getAttribute('data-sticky')).toBe('end');
        // Only the last cell is sticky: nothing after it to cover.
        expect(row.querySelectorAll('[data-sticky]')).toHaveLength(1);
      }
      expect(screen.getByRole('button', { name: 'Close XYZ-PERP position' })).toBeTruthy();
      unmount();
    }
  });

  it('6 px cells and row buttons, in a rule that wins over the base table and button', () => {
    const t = rules('Trading.module.css');
    expect(t).toMatch(
      /table\.positionsTable th,\s*table\.positionsTable td \{\s*padding-inline: 6px;\s*\}/,
    );
    expect(t).toMatch(
      /table\.positionsTable td\[data-sticky='end'\] button \{\s*padding-inline: 6px;\s*\}/,
    );
    // The base cells and buttons it narrows: one class and one element
    // (`.table td`) and one class (`.small`), below an element and a class.
    const ui = rules('ui.module.css');
    expect(ui).toMatch(/\.table td \{[^}]*padding: 0 var\(--space-8\)/);
    expect(ui).toMatch(/\.small \{[^}]*padding: 0 var\(--space-8\)/);
    // The action column sticks at the right edge of its scroll box.
    expect(ui).toMatch(/\.table \[data-sticky='end'\] \{[^}]*position: sticky;[^}]*right: 0/);
  });

  it('wider than its panel, the table scrolls in it: what the sticky column covers can be reached', () => {
    // The Trade screen's account panel scrolls both ways.
    expect(rules('Trading.module.css')).toMatch(/\.accountBody \{[^}]*overflow: auto/);
    // The Portfolio panels scroll at every width, not only under 1440 px
    // (at 1440 a seven figure PnL left the table 26 px wider than its
    // panel, clipped under Close with nothing to scroll).
    const p = rules('Portfolio.module.css');
    const at = p.indexOf('.mainColumn .panel > section {');
    expect(at).toBeGreaterThan(-1);
    expect(p.slice(at)).toMatch(/^[^}]*max-height: 60vh;\s*overflow: auto;/);
    const before = p.slice(0, at);
    // At the top level, in no @media block: as many braces closed as opened before it.
    expect(before.split('{').length).toBe(before.split('}').length);
  });
});

/** TIF and Reduce only are under the ticket's More (QA 57): open them. */
function moreOptions() {
  const more = screen.queryByRole('button', { name: /^More options/ });
  if (more !== null) fireEvent.click(more);
}

const closePrefill = { n: 1, side: 'sell' as const, qty: 200n as never, close: true };
const pressed = (name: string | RegExp) =>
  screen.getByRole('button', { name }).getAttribute('aria-pressed');

describe('N13: after the Close is sent, the ticket is the user own again', () => {
  it('from Limit: side, type, price, quantity, TIF and Reduce only come back', () => {
    const { orders, os } = trading();
    const { rerender } = render(<TicketPanel orders={orders} instrument={instrument} />);
    fireEvent.change(screen.getByLabelText('price'), { target: { value: '1500' } });
    fireEvent.change(screen.getByLabelText('quantity'), { target: { value: '0.5' } });
    moreOptions();
    fireEvent.change(screen.getByLabelText('time in force'), { target: { value: 'ioc' } });
    rerender(<TicketPanel orders={orders} instrument={instrument} prefill={closePrefill} />);
    const send = screen.getByRole<HTMLButtonElement>('button', { name: SEND });
    expect(send.textContent).toMatch(/^Sell 2\.00 XYZ-PERP at market/);
    fireEvent.click(send);
    expect(os.sent.at(-1)).toMatchObject({
      type: 'newOrder',
      side: 'sell',
      ordType: 'market',
      tif: 'ioc',
      qty: '200',
      reduceOnly: true,
    });
    // Not a filled "Sell 2" left with no position: the user's own order.
    expect(pressed('Limit')).toBe('true');
    expect(pressed('Buy / Long')).toBe('true');
    expect(screen.getByLabelText<HTMLInputElement>('price').value).toBe('1500');
    expect(screen.getByLabelText<HTMLInputElement>('quantity').value).toBe('0.5');
    moreOptions();
    expect(screen.getByLabelText<HTMLSelectElement>('time in force').value).toBe('ioc');
    expect(screen.getByRole<HTMLInputElement>('checkbox', { name: 'Reduce only' }).checked).toBe(
      false,
    );
  });

  it('an empty ticket stays empty: no quantity left from the Close', () => {
    const { orders } = trading();
    const { rerender } = render(<TicketPanel orders={orders} instrument={instrument} />);
    rerender(<TicketPanel orders={orders} instrument={instrument} prefill={closePrefill} />);
    expect(screen.getByLabelText<HTMLInputElement>('quantity').value).toBe('2.00');
    fireEvent.click(screen.getByRole('button', { name: SEND }));
    expect(screen.getByLabelText<HTMLInputElement>('quantity').value).toBe('');
    expect(screen.getByLabelText<HTMLInputElement>('price').value).toBe('');
    expect(pressed('Limit')).toBe('true');
  });

  it('from the Stop tab: the Close never sends the trigger, and the Stop form is back after', () => {
    const { orders, os } = trading();
    const { rerender } = render(<TicketPanel orders={orders} instrument={instrument} />);
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }));
    fireEvent.change(screen.getByLabelText('trigger price'), { target: { value: '1400' } });
    fireEvent.change(screen.getByLabelText('trigger quantity'), { target: { value: '1' } });
    rerender(<TicketPanel orders={orders} instrument={instrument} prefill={closePrefill} />);
    expect(pressed('Stop')).toBe('false');
    expect(pressed('Market')).toBe('true');
    fireEvent.click(screen.getByRole('button', { name: SEND }));
    expect(os.sent.at(-1)).toMatchObject({ type: 'newOrder', ordType: 'market', qty: '200' });
    expect((os.sent as { type: string }[]).some((m) => m.type === 'newTrigger')).toBe(false);
    expect(pressed('Stop')).toBe('true');
    expect(screen.getByLabelText<HTMLInputElement>('trigger price').value).toBe('1400');
    expect(screen.getByLabelText<HTMLInputElement>('trigger quantity').value).toBe('1');
  });

  it('a Close not sent (Limit chosen instead) keeps its quantity: the snapshot is for Send only', () => {
    const { orders } = trading();
    const { rerender } = render(<TicketPanel orders={orders} instrument={instrument} />);
    fireEvent.change(screen.getByLabelText('quantity'), { target: { value: '0.5' } });
    rerender(<TicketPanel orders={orders} instrument={instrument} prefill={closePrefill} />);
    fireEvent.click(screen.getByRole('button', { name: 'Limit' }));
    expect(screen.getByLabelText<HTMLInputElement>('quantity').value).toBe('2.00');
  });
});
