// @vitest-environment jsdom
// QA batch 38: the Positions columns fit the Trade screen's account panel
// at 1054 x 771 (N12), and the ticket is the user's own again after a
// position's Close is sent, quantity included (N13). QA batch 39: the run's
// realized line without the fills (N14), and why TP/SL's Place waits (N16).
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import type { Instrument, MarketStore } from '../src/store/market';
import { publishedFromWire } from '../src/units';
import { StopTab } from '../src/ui/StopTab';
import { TpSl } from '../src/ui/TpSl';
import { Portfolio } from '../src/ui/Portfolio';
import { OPEN_ONLY_TITLE, openPositionsRealized, SealingModal } from '../src/ui/RunStates';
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
function trading(extra: object = {}) {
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
  ms.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1, extra));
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
    expect(ui).toMatch(/\.small \{[^}]*padding: 0 10px/);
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

const E = '1806048000000000000';

/** A collateral view's position row: realised and fees in quanta (6 decimals). */
const viewRow = (instrument: number, lots: string, realised: string, fees: string) => ({
  positionId: String(instrument),
  instrument,
  lots,
  basis: '3010000000',
  entryPrice: '1505',
  mark: '1515',
  upnl: '20000000',
  realised,
  fees,
  funding: '0',
});

/**
 * After "New run started" (or the order session closed and opened again):
 * the account view's snapshot with its collateral rows, and no fills.
 */
function withoutFills(positions: object[], rows: object[]) {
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
  s.emit({ ...welcome, runId: 'r1' });
  s.emit({ ...welcome, runId: 'r2' });
  s.emit({
    type: 'accountSnapshot',
    id: 1,
    seq: '9',
    t: E,
    orders: [],
    positions,
    collateral: {
      seq: '9',
      t: E,
      cash: '100000000000',
      xyz: '0',
      equity: '100000000000',
      collateral: '100000000000',
      im: '0',
      mm: '0',
      ...(rows.length === 0 ? {} : { positions: rows }),
    },
    liquidation: null,
  });
  return { orders, s };
}

const perp2 = { ...instrument, id: 43, symbol: 'XYZ-PERP-2' } as unknown as Instrument;
/** The fake market with two perpetuals. */
const twoMarket = {
  instrument: (id: number) => (id === 42 ? instrument : id === 43 ? perp2 : undefined),
  instrumentList: () => [instrument, perp2],
  top: () => null,
  trades: () => [],
  mark: () => publishedFromWire('1510'),
  connectionState: () => 'open',
  subscribe: () => () => undefined,
  version: () => 0,
} as unknown as MarketStore;

const summary = () => screen.getByText(/^Realized this run/).closest('p');

describe('N14: the run realized line without the run fills', () => {
  it('the sum of the open positions rPnL net, said to cover open positions only', () => {
    // 42: realised 5, fees 1.5 (+3.50); 43: realised 0, fees 0.51 (-0.51).
    const { orders } = withoutFills(
      [
        { instrument: 42, lots: '200' },
        { instrument: 43, lots: '-100' },
      ],
      [viewRow(42, '200', '5000000', '1500000'), viewRow(43, '-100', '0', '510000')],
    );
    expect(orders.account.historyLoaded()).toBe(false);
    render(<Positions orders={orders} market={twoMarket} />);
    const p = summary();
    expect(p?.textContent).toBe(
      "Realized this run, open positions only (closed positions need the run's fills): ▲ +2.99 USDC",
    );
    expect(p?.getAttribute('title')).toBe(OPEN_ONLY_TITLE);
    expect(OPEN_ONLY_TITLE).toMatch(/^Open positions only.*closed positions need the run's fills$/);
    const value = p?.querySelector('[class*="num"]');
    expect(value?.getAttribute('title')).toMatch(/^2\.990000: Open positions only/);
    // Each row shows its own, as before.
    const rows = screen.getAllByRole('row').slice(1);
    expect(rows.map((r) => r.querySelectorAll('td')[7]?.textContent)).toEqual([
      '▲ +3.50',
      '▼ -0.51',
    ]);
  });

  it('a later collateral view moves it', () => {
    const { orders, s } = withoutFills(
      [{ instrument: 42, lots: '200' }],
      [viewRow(42, '200', '5000000', '1500000')],
    );
    render(<Positions orders={orders} market={twoMarket} />);
    expect(summary()?.textContent).toMatch(/: ▲ \+3\.50 USDC$/);
    act(() => {
      s.emit({
        type: 'collateral',
        seq: '10',
        t: E,
        cash: '100000000000',
        xyz: '0',
        equity: '100000000000',
        collateral: '100000000000',
        im: '0',
        mm: '0',
        positions: [viewRow(42, '200', '1000000', '3000000')],
      });
    });
    expect(summary()?.textContent).toMatch(/: ▼ -2\.00 USDC$/);
  });

  it('an open position with no row: "n/a" for every instrument (no silent part sum; QA 41)', () => {
    const { orders } = withoutFills(
      [
        { instrument: 42, lots: '200' },
        { instrument: 43, lots: '-100' },
      ],
      [viewRow(42, '200', '5000000', '1500000')],
    );
    expect(openPositionsRealized(orders, twoMarket)).toBeNull();
    render(<Positions orders={orders} market={twoMarket} />);
    expect(summary()?.textContent).toBe('Realized this run, every instrument: n/a');
  });

  it('with the run fills complete, the run total as before', () => {
    const { orders } = trading();
    // The replay finished: this run's fill history is all here (none).
    act(() => {
      orders.account.setReplaying(false);
    });
    expect(orders.account.historyLoaded()).toBe(true);
    render(<Positions orders={orders} market={fakeMarket} />);
    expect(summary()?.textContent).toMatch(/^Realized this run, every instrument: /);
    expect(summary()?.textContent).not.toMatch(/open positions only/);
  });
});

/** Both streams after a new run, the account view's rows and no fills: for the Portfolio and the seal. */
function bothWithoutFills(rows: object[]) {
  const net = new FakeNet();
  const options = { url: 'u', token: 't', socket: net.factory, timers: new FakeTimers() };
  const market = new MarketClient(options);
  const orders = new OrdersClient(options);
  market.start();
  const ms = net.last();
  orders.start();
  const os = net.last();
  ms.open();
  ms.emit({ ...welcome, runId: 'r2' });
  ms.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
  ms.emit(definition(43, 'XYZ-PERP-2', 'Perpetual', 2));
  os.open();
  os.emit({ ...welcome, runId: 'r1' });
  os.emit({ ...welcome, runId: 'r2' });
  os.emit({
    type: 'accountSnapshot',
    id: 1,
    seq: '9',
    t: E,
    orders: [],
    positions: [
      { instrument: 42, lots: '200' },
      { instrument: 43, lots: '-100' },
    ],
    collateral: {
      seq: '9',
      t: E,
      cash: '100000000000',
      xyz: '0',
      equity: '100000000000',
      collateral: '100000000000',
      im: '0',
      mm: '0',
      ...(rows.length === 0 ? {} : { positions: rows }),
    },
    liquidation: null,
  });
  expect(orders.account.historyLoaded()).toBe(false);
  return { market, orders, ms };
}

const BOTH_ROWS = [viewRow(42, '200', '5000000', '1500000'), viewRow(43, '-100', '0', '510000')];

describe('N14: the same sum on the Portfolio card and the sealing tile', () => {
  const card = () => screen.getByText('Realized · run').closest('div');

  it('the Portfolio card: the sum, "open positions only", and the same title', () => {
    const { market, orders } = bothWithoutFills(BOTH_ROWS);
    render(<Portfolio market={market} orders={orders} phase="live" onClose={() => {}} />);
    const c = card();
    expect(c?.textContent).toMatch(/\+2\.99Derived · open positions only$/);
    expect(c?.getAttribute('title')).toBe(`exact 2.990000: ${OPEN_ONLY_TITLE}`);
  });

  it('the Portfolio card: a position without its row is "n/a" (QA 41)', () => {
    const { market, orders } = bothWithoutFills([BOTH_ROWS[0] ?? {}]);
    render(<Portfolio market={market} orders={orders} phase="live" onClose={() => {}} />);
    const c = card();
    expect(c?.textContent).toMatch(/n\/aDerived · history not loaded$/);
    expect(c?.getAttribute('title')).toBe('History not loaded: open the order session to load it');
  });

  it('the sealing tile: "rPnL, open positions only", the sum and the same title', () => {
    const { market, orders, ms } = bothWithoutFills(BOTH_ROWS);
    act(() => {
      ms.emit({ type: 'runEnded', feedSeq: '5', releaseT: '5000' });
    });
    render(<SealingModal market={market} orders={orders} selected={null} />);
    const label = screen.getByText('rPnL, open positions only');
    expect(label.nextSibling?.textContent).toBe('+2.99');
    expect(label.parentElement?.getAttribute('title')).toBe(OPEN_ONLY_TITLE);
  });

  it('the sealing tile: a position without its row is "n/a" under "rPnL" (QA 41)', () => {
    const { market, orders, ms } = bothWithoutFills([BOTH_ROWS[1] ?? {}]);
    act(() => {
      ms.emit({ type: 'runEnded', feedSeq: '5', releaseT: '5000' });
    });
    render(<SealingModal market={market} orders={orders} selected={null} />);
    expect(screen.getByText('rPnL').nextSibling?.textContent).toBe('n/a');
    expect(screen.queryByText(/open positions only/)).toBeNull();
  });
});

describe('N16: TP/SL says why Place waits for a price off the tick', () => {
  const ON_TICK = 'Take profit price must be a multiple of the tick 0.01';

  it('the dialog: the sentence in full under Place, in its title and its description', () => {
    const { orders, market } = trading({ tick: '0.01' });
    const perp = market.store.instrument(42);
    if (perp === undefined) throw new Error('no instrument');
    render(<TpSl orders={orders} market={market.store} instrument={perp} lots={200n} />);
    fireEvent.click(screen.getByRole('button', { name: 'TP/SL XYZ-PERP position' }));
    fireEvent.change(screen.getByLabelText('take profit price'), {
      target: { value: '1100.005' },
    });
    const place = screen.getByRole<HTMLButtonElement>('button', { name: 'Place TP/SL' });
    expect(place.disabled).toBe(true);
    const line = place.nextElementSibling;
    expect(line?.textContent).toBe(ON_TICK);
    expect(place.title).toBe(ON_TICK);
    expect(place.getAttribute('aria-describedby')).toBe(line?.id);
    // Read whole: it wraps rather than end in an ellipsis.
    expect(line?.className).toMatch(/fieldLineWrap/);
    expect(line?.className).toMatch(/fieldError/);
    // A stop loss off the tick is named too; on the tick, the line is empty again.
    fireEvent.change(screen.getByLabelText('take profit price'), { target: { value: '1100' } });
    fireEvent.change(screen.getByLabelText('stop loss price'), { target: { value: '900.001' } });
    expect(line?.textContent).toBe('Stop loss price must be a multiple of the tick 0.01');
    fireEvent.change(screen.getByLabelText('stop loss price'), { target: { value: '900' } });
    expect(line?.textContent).toBe('');
    expect(line?.className).not.toMatch(/fieldLineWrap/);
    expect(place.disabled).toBe(false);
  });

  it("the Stop tab's pair says it too (its narrow field lines are cut)", () => {
    const { orders, market } = trading({ tick: '0.01' });
    const perp = market.store.instrument(42);
    if (perp === undefined) throw new Error('no instrument');
    render(<StopTab orders={orders} instrument={perp} market={market.store} />);
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }));
    fireEvent.change(screen.getByLabelText('trigger type'), { target: { value: 'tpsl' } });
    fireEvent.change(screen.getByLabelText('take profit price'), {
      target: { value: '1100.005' },
    });
    const place = screen.getByRole<HTMLButtonElement>('button', { name: 'Place TP/SL' });
    expect(place.disabled).toBe(true);
    expect(place.nextElementSibling?.textContent).toBe(ON_TICK);
  });

  it('the wrapping line: no fixed height, no nowrap, at least one line high', () => {
    const rule = /\.fieldLine\.fieldLineWrap \{([^}]*)\}/.exec(rules('ui.module.css'))?.[1] ?? '';
    expect(rule).toMatch(/height: auto;/);
    expect(rule).toMatch(/min-height: 14px;/);
    expect(rule).toMatch(/white-space: normal;/);
  });
});
