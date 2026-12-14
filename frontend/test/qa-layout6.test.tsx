// @vitest-environment jsdom
// QA batch 6: the ticket keeps its height in a short window and the book
// yields (37), the account tabs say when more are past the edge (41), the
// login card fits 1440 x 757 (42), and Place is the main submit's size (44).
import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import type { Instrument, MarketStore } from '../src/store/market';
import { publishedFromWire } from '../src/units';
import {
  AdvancedOptions,
  readAdvancedOpen,
  resetAdvancedOpen,
  TICKET_PREFS_KEY,
} from '../src/ui/AdvancedOptions';
import { SHORT } from '../src/ui/hooks';
import { fitLevels, FIT_MAX_LEVELS, FIT_MIN_LEVELS, Ladder } from '../src/ui/Ladder';
import { StopTab } from '../src/ui/StopTab';
import { tabOverflow } from '../src/ui/tabs';
import { TicketPanel } from '../src/ui/Trading';
import ui from '../src/ui/ui.module.css';
import { definition, FakeNet, FakeTimers, released } from './fake';

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  localStorage.clear();
  resetAdvancedOpen();
});

const css = (f: string) => readFileSync(join(process.cwd(), 'src/ui', f), 'utf8');
const rule = (text: string, selector: string) =>
  new RegExp(`(^|\\n)\\s*${selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')} \\{([^}]*)\\}`).exec(
    text,
  )?.[2] ?? '';
/** The text of a media block, from its query to the next top level rule. */
const media = (text: string, query: string) => {
  const at = text.indexOf(`@media ${query} {`);
  if (at < 0) return '';
  let depth = 0;
  for (let k = text.indexOf('{', at); k < text.length; k++) {
    if (text[k] === '{') depth++;
    else if (text[k] === '}' && --depth === 0) return text.slice(at, k + 1);
  }
  return '';
};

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

const market = {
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

/** A window of the short layout (1440 x 757): compact and 800 px tall or less. */
function shortWindow() {
  vi.stubGlobal('matchMedia', (q: string) => ({
    matches: q === SHORT || q === '(max-width: 1563px)',
    media: q,
    addEventListener: () => undefined,
    removeEventListener: () => undefined,
  }));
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

describe('37: the ticket keeps its height in a short window, the book yields', () => {
  it("the layout gives the ticket its own height under the book, in the hook's query", () => {
    expect(SHORT).toBe('(min-width: 760px) and (max-width: 1563px) and (max-height: 800px)');
    const block = media(css('App.module.css'), SHORT);
    // The book takes the rest; the ticket its content, capped so the book keeps four levels.
    expect(rule(block, '.body')).toMatch(
      /grid-template-rows: minmax\(0, 1fr\) fit-content\(calc\(100% - 290px\)\);/,
    );
    // The chain's contract column: the details give way, the ticket keeps its height.
    const chain = media(
      css('OptionsChain.module.css'),
      '(min-width: 1024px) and (max-width: 1563px) and (max-height: 800px)',
    );
    expect(rule(chain, '.contractColumn > .contract')).toMatch(/overflow-y: auto;/);
    expect(rule(chain, '.contractColumn > :not(.contract)')).toMatch(/flex: none;/);
  });

  it('levels a side: floor((book - 126) / 40), at least 4 and at most 12', () => {
    // Panes of (book - 126) / 2 each, rows of 20 px.
    const perSide = (book: number) => fitLevels((book - 126) / 2, 20);
    expect(perSide(342)).toBe(5); // 1440 x 757, Limit: 677 - 331 - 4
    expect(perSide(302)).toBe(4); // Stop with the options open: 677 - 371 - 4
    expect(perSide(200)).toBe(FIT_MIN_LEVELS);
    expect(perSide(900)).toBe(FIT_MAX_LEVELS);
    for (let h = 286; h <= 606; h++) expect(perSide(h)).toBe(Math.floor((h - 126) / 40));
  });

  it('the fitted ladder shows the whole levels its panes hold, measured', () => {
    vi.stubGlobal('ResizeObserver', ReportOnce);
    vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(108);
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
    const { rerender } = render(
      <Ladder store={client.store} id={42} fit onBars={() => undefined} />,
    );
    const rows = (name: string) =>
      within(screen.getByRole('table', { name })).getAllByRole('row').length - 1;
    // 108 px panes of 20 px rows: five levels a side.
    expect(rows('Asks (sell orders)')).toBe(5);
    expect(rows('Bids (buy orders)')).toBe(5);
    // Not fitted (the taller layouts): the 20 levels, cut by the panes as before.
    rerender(<Ladder store={client.store} id={42} />);
    expect(rows('Bids (buy orders)')).toBe(20);
  });

  it("the bar switch is the Size and Total heads, with the scale in the pressed one's title", () => {
    vi.stubGlobal('ResizeObserver', ReportOnce);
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
    ms.emit({
      type: 'bookSnapshot',
      ...released(2),
      instrument: 42,
      instSeq: '1',
      part: 0,
      lastPart: true,
      levels: [
        { side: 'bid', price: '2990', qty: '100' },
        { side: 'ask', price: '3010', qty: '250' },
      ],
    });
    const onBars = vi.fn();
    render(<Ladder store={client.store} id={42} fit bars="level" onBars={onBars} />);
    // No BARS row of its own.
    expect(screen.queryByRole('group', { name: 'bars' })).toBeNull();
    expect(screen.queryByTestId('bars-scale')).toBeNull();
    const size = screen.getByRole('button', { name: /^Size/ });
    const total = screen.getByRole('button', { name: /^Total/ });
    expect(size.getAttribute('aria-pressed')).toBe('true');
    expect(total.getAttribute('aria-pressed')).toBe('false');
    expect(size.title).toMatch(/max 2\.50 = 70%/);
    expect(total.title).not.toMatch(/max/);
    fireEvent.click(total);
    expect(onBars).toHaveBeenCalledWith('cumulative');
    // The heads with buttons are a layout table, not hidden from assistive tech.
    expect(size.closest('table')?.getAttribute('aria-hidden')).toBeNull();
    const book = css('Book.module.css');
    expect(rule(book, ".headToggle[aria-pressed='true']")).toMatch(
      /color: var\(--accent-text\);[^]*text-decoration: underline;/,
    );
  });

  it("Stop is a tab of the ticket: the Stop form on the ticket's side, its fields on one row", () => {
    shortWindow();
    const { orders, s } = session();
    render(<TicketPanel orders={orders} instrument={perp} market={market} />);
    const type = screen.getByRole('group', { name: 'type' });
    expect(
      within(type)
        .getAllByRole('button')
        .map((b) => b.textContent),
    ).toEqual(['Limit', 'Market', 'Stop']);
    // The old Stop row under the ticket is gone: Stop is here.
    expect(screen.queryByText('Stop / trigger orders')).toBeNull();
    fireEvent.click(within(type).getByRole('button', { name: 'Stop' }));
    expect(within(type).getByRole('button', { name: 'Stop' }).getAttribute('aria-pressed')).toBe(
      'true',
    );
    expect(within(type).getByRole('button', { name: 'Limit' }).getAttribute('aria-pressed')).toBe(
      'false',
    );
    // The order's own fields give way to the Stop form's.
    expect(screen.queryByLabelText('price')).toBeNull();
    expect(screen.queryByLabelText('trigger side')).toBeNull();
    const trigger = screen.getByLabelText('trigger price');
    const qty = screen.getByLabelText('trigger quantity');
    expect(screen.getByText('Trigger (last)')).toBeTruthy();
    // Trigger and quantity on one row.
    expect(trigger.closest(`.${ui.fieldRow}`)).toBe(qty.closest(`.${ui.fieldRow}`));
    // The side is the ticket's toggle: a sell stop triggers at or under its level.
    fireEvent.click(screen.getByRole('button', { name: 'Sell / Short' }));
    expect(screen.getByText('≤ last')).toBeTruthy();
    fireEvent.change(trigger, { target: { value: '1000' } });
    fireEvent.change(qty, { target: { value: '0.01' } });
    expect(screen.getByRole('group', { name: 'trigger preview' }).textContent).toMatch(
      /Market order at last ≤ 1,000\.00 · ≈ /,
    );
    const place = screen.getByRole('button', { name: 'Place stop market' });
    expect(place.className).toContain(ui.sellButton);
    const before = s.sent.length;
    fireEvent.click(place);
    const sent = s.sent.slice(before) as { type: string; side: string }[];
    expect(sent.map((m) => [m.type, m.side])).toEqual([['placeTrigger', 'sell']]);
    // Back to Limit: the order's fields again, the Stop form kept (hidden) with what was typed.
    fireEvent.click(within(type).getByRole('button', { name: 'Limit' }));
    expect(screen.getByLabelText('price')).toBeTruthy();
    fireEvent.click(within(type).getByRole('button', { name: 'Stop' }));
    expect(screen.getByLabelText<HTMLInputElement>('trigger price').value).toBe('1000');
  });

  it('the short ticket: % chips, the preview on one line with IM · Fee, options under More, Available under the submit', () => {
    shortWindow();
    const { orders } = session();
    render(<TicketPanel orders={orders} instrument={perp} market={market} />);
    expect(screen.getByLabelText('quantity, percent of the affordable size').hidden).toBe(true);
    expect(screen.getByRole('button', { name: '25%' })).toBeTruthy();
    const preview = screen.getByRole('group', { name: 'pre-trade preview' });
    const badge = within(preview).getByRole('button', { name: 'IM · Fee' });
    expect(preview.dataset.estimates).toBe('false');
    fireEvent.click(badge);
    expect(preview.dataset.estimates).toBe('true');
    // Closed, the options are their summary; TIF and COD are not shown.
    const ticket = within(screen.getByRole('form', { name: 'order ticket' }));
    expect(ticket.getByText('GTC · COD off')).toBeTruthy();
    expect(ticket.queryByLabelText('time in force')).toBeNull();
    fireEvent.click(ticket.getByRole('button', { name: /^More options/ }));
    expect(ticket.getByLabelText('time in force')).toBeTruthy();
    expect(ticket.getByText(/^Cancel on disconnect/)).toBeTruthy();
    expect(readAdvancedOpen(localStorage)).toBe(true);
    const send = screen.getByRole('button', { name: /^Buy XYZ-PERP/ });
    expect(send.className).toContain(ui.large);
    // The compact line ("Available —"), not the wide layout's row.
    const avail = ticket.getByText(/^Available —/);
    expect(send.compareDocumentPosition(avail) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    const trading = css('Trading.module.css');
    expect(rule(trading, '.advancedLine')).toMatch(/height: 24px;/);
  });

  it('More or Less is one choice for both tabs, kept across reloads', () => {
    localStorage.setItem(TICKET_PREFS_KEY, JSON.stringify({ advanced: true }));
    render(
      <>
        <AdvancedOptions summary="GTC · COD on">
          <span>first</span>
        </AdvancedOptions>
        <AdvancedOptions summary="GTC · COD on">
          <span>second</span>
        </AdvancedOptions>
      </>,
    );
    expect(screen.getByText('first')).toBeTruthy();
    expect(screen.getByText('second')).toBeTruthy();
    act(() => {
      fireEvent.click(screen.getAllByRole('button', { name: 'Less options' })[0] as HTMLElement);
    });
    expect(screen.queryByText('first')).toBeNull();
    expect(screen.queryByText('second')).toBeNull();
    expect(JSON.parse(localStorage.getItem(TICKET_PREFS_KEY) ?? 'null')).toEqual({
      advanced: false,
    });
    localStorage.setItem(TICKET_PREFS_KEY, '{not json');
    expect(readAdvancedOpen(localStorage)).toBe(false);
  });

  it('the taller layouts keep the ticket as it was: no Stop tab, the Stop row under it', () => {
    const { orders } = session();
    render(<TicketPanel orders={orders} instrument={perp} market={market} />);
    expect(
      within(screen.getByRole('group', { name: 'type' }))
        .getAllByRole('button')
        .map((b) => b.textContent),
    ).toEqual(['Limit', 'Market']);
    expect(screen.getByText('Stop / trigger orders')).toBeTruthy();
    expect(screen.queryByRole('button', { name: /^More options/ })).toBeNull();
  });
});

describe("44: Place is the main submit's pattern and height", () => {
  it("a 40 px block button in the side's colour, as Buy and Sell", () => {
    const { orders } = session();
    render(<StopTab orders={orders} instrument={perp} market={market} />);
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }));
    const place = screen.getByRole('button', { name: 'Place stop market' });
    expect(place.className).toContain(ui.large);
    expect(place.className).toContain(ui.block);
    expect(place.className).not.toContain(ui.small);
    // The form starts on Sell.
    expect(place.className).toContain(ui.sellButton);
    fireEvent.change(screen.getByLabelText('trigger side'), { target: { value: 'buy' } });
    expect(place.className).toContain(ui.buyButton);
    expect(rule(css('ui.module.css'), '.large')).toMatch(/height: 40px;/);
  });
});

describe('41: the account tabs say when more are past the edge', () => {
  /** A tab row 300 px wide whose tabs are 120 px each, scrolled `scroll` px. */
  function row(scroll: number) {
    const list = document.createElement('span');
    const names = ['Positions', 'Open orders', 'Fills', 'Order history', 'Account events'];
    names.forEach((n, k) => {
      const t = document.createElement('button');
      t.setAttribute('role', 'tab');
      t.append(n);
      const count = document.createElement('span');
      count.textContent = '0';
      t.append(count);
      t.getBoundingClientRect = () =>
        ({ left: k * 120 - scroll, right: (k + 1) * 120 - scroll }) as DOMRect;
      list.append(t);
    });
    list.getBoundingClientRect = () => ({ left: 0, right: 300 }) as DOMRect;
    Object.defineProperties(list, {
      scrollLeft: { value: scroll },
      clientWidth: { value: 300 },
      scrollWidth: { value: 600 },
    });
    return list;
  }

  it('names the tabs cut or past the edges, and the edge to fade', () => {
    expect(tabOverflow(row(0))).toEqual({
      fade: 'right',
      hidden: ['Fills', 'Order history', 'Account events'],
      next: 'Fills',
    });
    expect(tabOverflow(row(150))).toEqual({
      fade: 'both',
      hidden: ['Positions', 'Open orders', 'Order history', 'Account events'],
      next: 'Order history',
    });
    expect(tabOverflow(row(300))).toEqual({
      fade: 'left',
      hidden: ['Positions', 'Open orders', 'Fills'],
      next: null,
    });
  });

  it('the row fades where tabs are past its edge', () => {
    const trading = css('Trading.module.css');
    expect(rule(trading, ".accountTabs[data-fade='right']")).toMatch(/mask-image: linear-gradient/);
    expect(rule(trading, ".accountTabs[data-fade='left']")).toMatch(/mask-image: linear-gradient/);
    expect(rule(trading, ".accountTabs[data-fade='both']")).toMatch(/mask-image: linear-gradient/);
  });
});

describe('42: the login card fits a 757 px window', () => {
  it('24 px over the card at least, and a tighter card at 800 px tall or less', () => {
    const app = css('App.module.css');
    expect(rule(app, '.gatePage')).toMatch(/padding: 24px 120px 88px;/);
    expect(rule(media(app, '(width < 1280px)'), '.gatePage')).toMatch(/padding: 24px 40px 88px;/);
    expect(rule(media(app, '(width < 1000px)'), '.gatePage')).toMatch(/padding: 24px 16px 72px;/);
    const short = media(app, '(max-height: 800px) and (width >= 1000px)');
    expect(rule(short, '.card')).toMatch(/gap: 12px;[^]*padding: 24px;/);
    expect(rule(short, '.gatePage')).toMatch(/padding-bottom: 48px;/);
    expect(rule(short, '.gatePage > .footer')).toMatch(/bottom: 16px;/);
  });
});
