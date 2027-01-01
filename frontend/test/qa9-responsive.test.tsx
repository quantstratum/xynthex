// @vitest-environment jsdom
// QA round 9, item 57: the ticket is one pattern at every width and height
// (Limit | Market | Stop, the options under More), the book shows whole
// levels only at every size, and the account tab row keeps its bulk
// action (Close all, or Cancel all on Open orders) in view on every tab.
import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import type { Instrument, MarketStore } from '../src/store/market';
import { publishedFromWire } from '../src/units';
import { resetAdvancedOpen } from '../src/ui/AdvancedOptions';
import { OVERSCAN_AT_BEST } from '../src/ui/Ladder';
import { OrderBook } from '../src/ui/OrderBook';
import { AccountTabs, TicketPanel } from '../src/ui/Trading';
import { definition, FakeNet, FakeTimers, released } from './fake';

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  localStorage.clear();
  resetAdvancedOpen();
});

const css = (f: string) => readFileSync(join(process.cwd(), 'src/ui', f), 'utf8');

/** The windows QA measured, and a wide and a narrow one. */
const WINDOWS = [
  [1440, 757],
  [1440, 900],
  [1024, 757],
  [1024, 768],
  [768, 857],
  [768, 1024],
  [1920, 1080],
  [500, 900],
] as const;

/** A media query's pixel count (digits only, matched below). */
const px = (digits: string | undefined): number => JSON.parse(digits ?? '0') as number;

/** Whether one media condition holds in a window `w` x `h` (the forms this app writes). */
function holds(cond: string, w: number, h: number): boolean {
  const m = /^\((min|max)-(width|height): (\d+)px\)$/.exec(cond.trim());
  if (m !== null) {
    const v = m[2] === 'width' ? w : h;
    const n = px(m[3]);
    return m[1] === 'min' ? v >= n : v <= n;
  }
  const r = /^\((width|height) (<|>=|>|<=) (\d+)px\)$/.exec(cond.trim());
  if (r !== null) {
    const v = r[1] === 'width' ? w : h;
    const n = px(r[3]);
    return r[2] === '<' ? v < n : r[2] === '>=' ? v >= n : r[2] === '>' ? v > n : v <= n;
  }
  // print and the rest: not on this screen.
  return false;
}

/** A browser window `w` x `h` as `matchMedia` answers it. */
function windowOf(w: number, h: number) {
  vi.stubGlobal('matchMedia', (q: string) => ({
    matches: q.split(', ').some((one) => one.split(' and ').every((c) => holds(c, w, h))),
    media: q,
    addEventListener: () => undefined,
    removeEventListener: () => undefined,
  }));
}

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

const fakeMarket = {
  instrument: () => perp,
  subscribe: () => () => undefined,
  version: () => 0,
  connectionState: () => 'open',
  trades: () => [],
  mark: () => publishedFromWire('1500'),
  indexValue: () => null,
  top: () => null,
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

/** XYZ-PERP with 20 levels a side. */
function book() {
  const net = new FakeNet();
  const client = new MarketClient({
    url: 'u',
    token: 't',
    socket: net.factory,
    timers: new FakeTimers(),
  });
  client.start();
  const ms = net.last();
  ms.open();
  ms.emit(welcome);
  ms.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
  client.watchInstrument(42);
  const levels = [];
  for (let k = 1; k <= 20; k++) {
    levels.push({ side: 'bid', price: String(3000 - k), qty: '100' });
    levels.push({ side: 'ask', price: String(3000 + k), qty: '100' });
  }
  ms.emit({
    type: 'bookSnapshot',
    ...released(2),
    instrument: 42,
    instSeq: '1',
    part: 0,
    lastPart: true,
    levels,
  });
  return client;
}

/** A ResizeObserver that reports each element once, as a browser does when it starts observing. */
class ReportOnce {
  constructor(private readonly cb: ResizeObserverCallback) {}
  observe() {
    this.cb([], this);
  }
  unobserve() {}
  disconnect() {}
}

describe('57: one ticket at every width and height', () => {
  it.each(WINDOWS)(
    '%i x %i: Limit | Market | Stop, the options under More, Available under the submit',
    (w, h) => {
      windowOf(w, h);
      const { orders } = session();
      render(<TicketPanel orders={orders} instrument={perp} market={fakeMarket} />);
      const ticket = within(screen.getByRole('form', { name: 'order ticket' }));
      expect(
        within(ticket.getByRole('group', { name: 'type' }))
          .getAllByRole('button')
          .map((b) => b.textContent),
      ).toEqual(['Limit', 'Market', 'Stop']);
      // No Stop section of its own under the ticket (768 x 857 had it, out of view).
      expect(screen.queryByText('Stop / trigger orders')).toBeNull();
      // TIF and COD under More; the % chips; the one Available line, under the submit.
      expect(ticket.getByRole('button', { name: /^More options: GTC · COD off/ })).toBeTruthy();
      expect(ticket.queryByLabelText('time in force')).toBeNull();
      expect(ticket.getByRole('button', { name: '25%' })).toBeTruthy();
      const send = ticket.getByRole('button', { name: /^Buy XYZ-PERP/ });
      const avail = ticket.getAllByText(/^Available/);
      expect(avail).toHaveLength(1);
      expect(
        send.compareDocumentPosition(avail[0] as Node) & Node.DOCUMENT_POSITION_FOLLOWING,
      ).toBeTruthy();
      // The Stop tab: the Stop form on the ticket's side, in place of the order's fields.
      fireEvent.click(ticket.getByRole('button', { name: 'Stop' }));
      expect(screen.queryByLabelText('price')).toBeNull();
      expect(screen.getByLabelText('trigger price')).toBeTruthy();
    },
  );

  it('the ticket keeps its own height under the book at any height; the book takes the rest', () => {
    // The rule that pins it holds at every compact size, not only 800 px tall or less.
    const app = css('App.module.css');
    const at = app.indexOf('@media (max-width: 1563px) {');
    const block = app.slice(at, app.indexOf('\n}\n', at));
    expect(block).toMatch(
      /\.body \{[^}]*grid-template-rows: minmax\(0, 1fr\) fit-content\(calc\(100% - 290px\)\);/,
    );
    expect(app).not.toMatch(/max-height: 800px\) \{\s*\.body/);
    // And the old 446 / 294 split, which scrolled the ticket at 1440 x 900 and 768 x 857, is gone.
    expect(app).not.toMatch(/446fr/);
    const chain = css('OptionsChain.module.css');
    expect(chain).toMatch(
      /@media \(min-width: 1024px\) and \(max-width: 1563px\) \{\s*\.contractColumn > \.contract/,
    );
    expect(chain).not.toMatch(/max-height: 800px\) \{\s*\.contractColumn/);
  });
});

describe('57: the book shows whole levels only, at every size', () => {
  // Pane heights measured in Chromium at 1440 x 757, 1440 x 900, 768 x 857
  // and 768 x 1024 (rows of 20 px), and a pane under two rows.
  it.each([
    [1440, 757, 108, 5],
    [1440, 900, 161, 8],
    [768, 857, 136, 6],
    [768, 1024, 186, 9],
    [1920, 1080, 37, 1],
  ] as const)('%i x %i: a %i px pane shows %i whole levels a side', (w, h, pane, levels) => {
    windowOf(w, h);
    vi.stubGlobal('ResizeObserver', ReportOnce);
    vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(pane);
    const client = book();
    render(<OrderBook store={client.store} id={42} />);
    for (const [side, name] of [
      ['asks', 'Asks (sell orders)'],
      ['bids', 'Bids (buy orders)'],
    ] as const) {
      // Every row in view is whole: the side is as tall as its whole rows, none cut at the pane's edge.
      expect(screen.getByRole('group', { name: side }).style.maxHeight, name).toBe(
        `${levels * 20}px`,
      );
      expect(levels * 20, name).toBeLessThanOrEqual(pane);
      // The next ones are drawn past the edge, for the scroll.
      const rows = within(screen.getByRole('table', { name })).getAllByRole('row').length - 1;
      expect(rows, name).toBe(levels + OVERSCAN_AT_BEST);
    }
  });
});

describe('57: the account tab row keeps its bulk action in view', () => {
  function account() {
    const { orders, s } = session();
    const client = book();
    act(() => {
      s.emit({ type: 'position', seq: '3', t: '1806048000000000000', instrument: 42, lots: '5' });
    });
    render(<AccountTabs orders={orders} market={client.store} selected={42} />);
    return { s };
  }

  it('Close all on every tab but Open orders, where it is Cancel all', () => {
    account();
    for (const tab of [/^Positions/, /^Fills/, /^Order history/, /^Account events/]) {
      fireEvent.click(screen.getByRole('tab', { name: tab }));
      const close = screen.getByRole<HTMLButtonElement>('button', { name: 'Close all' });
      expect(close.disabled, String(tab)).toBe(false);
      // The verb, whole, with its tooltip.
      expect(close.title).toBe('Close all');
    }
    fireEvent.click(screen.getByRole('tab', { name: /^Open orders/ }));
    expect(screen.queryByRole('button', { name: 'Close all' })).toBeNull();
    const cancel = screen.getByRole<HTMLButtonElement>('button', { name: 'Cancel all' });
    expect(cancel.title).toBe('Cancel all: No open order');
  });

  it('Close all from Order history asks, then closes the position at market', () => {
    const { s } = account();
    fireEvent.click(screen.getByRole('tab', { name: /^Order history/ }));
    fireEvent.click(screen.getByRole('button', { name: 'Close all' }));
    const bar = screen.getByRole('alertdialog', { name: 'Close all' });
    expect(bar.textContent).toMatch(/^Close 1 position at market \(IOC\)\?/);
    const before = s.sent.length;
    fireEvent.click(within(bar).getByRole('button', { name: 'Close all' }));
    expect(s.sent.slice(before)).toEqual([
      expect.objectContaining({ type: 'newOrder', side: 'sell', ordType: 'market', tif: 'ioc' }),
    ]);
  });

  it('under 1280 px the verb alone shows; the scope stays in the name and the tooltip', () => {
    account();
    fireEvent.click(screen.getByRole('checkbox', { name: 'This instrument' }));
    const close = screen.getByRole('button', { name: 'Close all on XYZ-PERP' });
    expect(close.title).toBe('Close all on XYZ-PERP');
    const scope = close.querySelector('span > span');
    expect(scope?.textContent).toBe(' on XYZ-PERP');
    expect(scope?.parentElement?.firstChild?.textContent).toBe('Close all');
    const trading = css('Trading.module.css');
    const narrow = /@media \(width < 1280px\) \{([^]*?)\n\}/.exec(trading)?.[1] ?? '';
    expect(narrow).toMatch(/\.bulkScope \{[^}]*clip-path: inset\(50%\);/);
    // The actions never shrink; the tabs scroll.
    expect(/\.accountActions \{([^}]*)\}/.exec(trading)?.[1]).toMatch(/flex: none;/);
  });
});
