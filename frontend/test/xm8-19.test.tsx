// @vitest-environment jsdom
// XM8-19: the preferences dialog, rejection and field wording, history not
// yet loaded, and the contract size on the ticket.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { act, cleanup, fireEvent, render, renderHook, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { OrdersClient } from '../src/client/orders';
import type { Instrument, MarketStore } from '../src/store/market';
import { publishedFromWire } from '../src/units';
import { contractHint } from '../src/ui/contract';
import { COMPACT_MAX_PX } from '../src/ui/hooks';
import { revealFocused } from '../src/ui/reveal';
import { tabStops } from '../src/ui/popover';
import { rejectLine } from '../src/ui/rejects';
import { NavRail, statusLabel } from '../src/ui/Shell';
import { StopTab } from '../src/ui/StopTab';
import { TpSl, TpSlFields } from '../src/ui/TpSl';
import { faultText } from '../src/ui/App';
import { useReconnectOnStart } from '../src/ui/hooks';
import { persistentFault } from '../src/client/connection';
import { MarketClient } from '../src/client/market';
import { triggerClosed } from '../src/store/run';
import { Tape } from '../src/ui/Tape';
import { AccountEvents, Fills, OpenOrders, OrderHistory, TicketPanel } from '../src/ui/Trading';
import { FakeNet, FakeTimers, type FakeSocket } from './fake';
import type { Status } from '../src/wire/messages';

afterEach(cleanup);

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
const sessionInfo = {
  type: 'sessionInfo',
  session: 3,
  account: 7,
  cod: 'off',
  cashDecimals: 6,
  xyzQuantum: '0.001',
};
const stored = (acctSeq: number) => ({
  acctSeq: String(acctSeq),
  seq: String(100 + acctSeq),
  index: 0,
  t: E,
  session: 3,
  replayed: false,
});
const openOrder = {
  type: 'openOrder',
  seq: '10',
  t: E,
  orderId: '5001',
  clOrdId: '1',
  session: 3,
  instrument: 42,
  side: 'buy',
  price: '3001',
  leaves: '200',
  cumQty: '0',
  status: 'new',
};
const spec = (contractSize: string, kind = 'Perpetual', symbol = 'XYZ-PERP') =>
  ({
    id: 42,
    symbol,
    kind,
    underlying: 'XYZ',
    quote: 'USDC',
    tick: publishedFromWire('0.5'),
    lot: publishedFromWire('0.01'),
    contractSize: publishedFromWire(contractSize),
    minQty: 1n,
    maxQty: 1000n,
    expiry: 0n,
    strike: publishedFromWire('0'),
    putCall: 'None',
    status: 'Active',
  }) as unknown as Instrument;
const instrument = spec('1');
const marketOf = (i: Instrument) =>
  ({
    instrument: (id: number) => (id === 42 ? i : undefined),
    mark: () => null,
    trades: () => [],
    subscribe: () => () => undefined,
    version: () => 0,
  }) as unknown as MarketStore;
const market = marketOf(instrument);

function setup() {
  const net = new FakeNet();
  const timers = new FakeTimers();
  const orders = new OrdersClient({ url: 'u', token: 't', socket: net.factory, timers });
  orders.start();
  net.last().open();
  net.last().emit(welcome);
  return { orders, s: net.last() };
}
const openSession = (s: FakeSocket, orders: OrdersClient) => {
  act(() => {
    orders.openSession('off');
    s.emit(sessionInfo);
  });
};

describe('the preferences dialog keeps the focus as TP/SL does', () => {
  it('Done closes it and returns to Prefs', () => {
    render(<NavRail view="trade" onView={() => undefined} />);
    const prefs = screen.getByText('Prefs').closest('button') as HTMLButtonElement;
    fireEvent.click(prefs);
    fireEvent.click(screen.getByRole('button', { name: 'Done' }));
    expect(screen.queryByRole('dialog', { name: 'preferences' })).toBeNull();
    expect(document.activeElement).toBe(prefs);
  });

  it('a hidden control is not a tab stop', () => {
    const el = document.createElement('div');
    el.innerHTML =
      '<input type="hidden"><button hidden>a</button><span hidden><button>b</button></span><button>d</button>';
    expect(tabStops(el).map((x) => x.textContent)).toEqual(['d']);
  });

  it('Tab and Shift+Tab stay inside; Escape closes and returns to Prefs', () => {
    render(<NavRail view="trade" onView={() => undefined} />);
    const prefs = screen.getByText('Prefs').closest('button') as HTMLButtonElement;
    fireEvent.click(prefs);
    const dialog = screen.getByRole('dialog', { name: 'preferences' });
    expect(dialog.getAttribute('aria-modal')).toBeNull();
    const radio = document.activeElement as HTMLInputElement;
    expect(radio.type).toBe('radio');
    expect(radio.checked).toBe(true);
    const done = screen.getByRole('button', { name: 'Done' });
    // Two stops: the checked radio and Done, in a loop.
    fireEvent.keyDown(radio, { key: 'Tab', shiftKey: true });
    expect(document.activeElement).toBe(done);
    fireEvent.keyDown(done, { key: 'Tab' });
    expect(document.activeElement).toBe(radio);
    expect(screen.getByRole('dialog', { name: 'preferences' })).toBeTruthy();
    fireEvent.keyDown(radio, { key: 'Escape' });
    expect(screen.queryByRole('dialog', { name: 'preferences' })).toBeNull();
    expect(document.activeElement).toBe(prefs);
  });

  it('a radio group is one Tab stop: its checked radio', () => {
    const el = document.createElement('div');
    el.innerHTML =
      '<button>a</button><input type="radio" name="t"><input type="radio" name="t" checked><button>b</button>';
    const stops = tabStops(el);
    expect(stops.map((x) => x.tagName)).toEqual(['BUTTON', 'INPUT', 'BUTTON']);
    expect((stops[1] as HTMLInputElement).checked).toBe(true);
  });
});

describe('account events word a rejection as the ticket does', () => {
  it('a known reason reads as a sentence, with its code after it', () => {
    expect(rejectLine('BookRefused (RiskPriceBand)')).toBe(
      'The price is too far from the market; move it closer · BookRefused (RiskPriceBand)',
    );
    expect(rejectLine('PriceBand')).toMatch(/^The price is outside .* · PriceBand$/);
    expect(rejectLine('SomethingNew')).toBe('SomethingNew');
    // A report's text that names the sub-reason joins it.
    expect(rejectLine('BookRefused', 'RiskPriceBand')).toBe(
      'The price is too far from the market; move it closer · BookRefused (RiskPriceBand)',
    );
    // Any other text is kept after it, in every view (even a word the
    // sentence happens to contain).
    expect(rejectLine('BookRefused', 'free text here')).toBe(
      'The book refused the order · BookRefused (free text here)',
    );
    expect(rejectLine('BookRefused', 'SelfTrade')).toMatch(/ · BookRefused \(SelfTrade\)$/);
  });

  it('the Trade panel no longer leads with the raw code', () => {
    const { s, orders } = setup();
    openSession(s, orders);
    act(() => {
      s.emit({
        type: 'orderRejected',
        ...stored(1),
        orderId: '0',
        clOrdId: '9',
        instrument: 42,
        side: 'buy',
        cumQty: '0',
        cumCash: '0',
        leaves: '0',
        status: 'rejected',
        reqRef: '1',
        reqSession: 3,
        reason: 'InsufficientCollateral',
        subCode: 0,
        text: '',
      });
    });
    render(<AccountEvents orders={orders} market={market} />);
    const line = screen.getByRole('region', { name: 'account events' }).textContent;
    // The same rows as Portfolio's: the kind, then the reason in words.
    expect(line).toMatch(/Order rejectedNot enough collateral/);
    expect(line).not.toMatch(/rejected: InsufficientCollateral/);
    expect(line).toMatch(/· InsufficientCollateral/);
  });
});

describe('inline Modify words a bad field as the ticket does', () => {
  it('a price off the tick: a sentence tied to the input, nothing sent', () => {
    const { s, orders } = setup();
    openSession(s, orders);
    act(() => {
      s.emit(openOrder);
    });
    render(<OpenOrders orders={orders} market={market} />);
    fireEvent.click(screen.getByLabelText('modify 5001'));
    const price = screen.getByLabelText('new price 5001');
    const before = s.sent.length;
    fireEvent.change(price, { target: { value: '998.55' } });
    fireEvent.keyDown(price, { key: 'Enter' });
    expect(s.sent.length).toBe(before);
    expect(price.getAttribute('aria-invalid')).toBe('true');
    const id = price.getAttribute('aria-describedby');
    expect(id).toBeTruthy();
    const msg = document.getElementById(id ?? '')?.textContent ?? '';
    expect(msg).toMatch(/Price must be a multiple of the tick 0\.5/);
    expect(msg).not.toMatch(/whole multiple|is not a number|out of range/);
    // In a full-width row under the order, never in the sticky action cell,
    // which keeps its buttons only.
    const problem = document.getElementById(id ?? '');
    expect(problem?.closest('[data-sticky]')).toBeNull();
    expect(problem?.closest('tr')).toBe(price.closest('tr')?.nextElementSibling);
    const cell = price.closest('tr')?.querySelector('[data-sticky]');
    const shown = [...(cell?.childNodes ?? [])].filter(
      // The visually hidden live region aside.
      (n) => n.nodeType === 3 || (n as HTMLElement).getAttribute('role') !== 'status',
    );
    expect(
      shown.every((n) =>
        n.nodeType === 3
          ? (n.textContent ?? '').trim() === ''
          : (n as HTMLElement).tagName === 'BUTTON',
      ),
    ).toBe(true);
    expect(screen.getByLabelText('new quantity 5001').getAttribute('aria-invalid')).toBe('false');
    // A fixed price clears it.
    fireEvent.change(price, { target: { value: '1500' } });
    fireEvent.keyDown(price, { key: 'Enter' });
    expect(s.sent.length).toBe(before + 1);
  });

  it('not a number and below zero use the ticket sentences', () => {
    const { s, orders } = setup();
    openSession(s, orders);
    act(() => {
      s.emit(openOrder);
    });
    render(<OpenOrders orders={orders} market={market} />);
    fireEvent.click(screen.getByLabelText('modify 5001'));
    const price = screen.getByLabelText('new price 5001');
    fireEvent.change(price, { target: { value: 'abc' } });
    fireEvent.keyDown(price, { key: 'Enter' });
    expect(screen.getByText(/Price is not a number/)).toBeTruthy();
    fireEvent.change(price, { target: { value: '-1' } });
    fireEvent.keyDown(price, { key: 'Enter' });
    expect(screen.getByText(/Price must be above 0/)).toBeTruthy();
  });
});

describe('history views before the order session', () => {
  const NOT_LOADED = 'History not loaded: open the order session to load it';

  it('say the history is not loaded, then that it is empty once it is', () => {
    const { orders } = setup();
    render(
      <>
        <Fills orders={orders} market={market} />
        <OrderHistory orders={orders} market={market} />
        <AccountEvents orders={orders} market={market} />
        <Fills orders={orders} market={market} wide />
      </>,
    );
    expect(screen.getAllByText(NOT_LOADED)).toHaveLength(4);
    expect(screen.queryByText(/No fills yet|No ended orders|No account events/)).toBeNull();
    act(() => {
      orders.account.setReplaying(false);
    });
    expect(screen.queryByText(NOT_LOADED)).toBeNull();
    expect(screen.getAllByText(/No fills yet/)).toHaveLength(2);
    expect(screen.getByText(/No ended orders yet/)).toBeTruthy();
    expect(screen.getByText(/No account events yet/)).toBeTruthy();
  });

  it('Trades "Mine" too', () => {
    const { orders } = setup();
    render(<Tape store={market} id={42} orders={orders} />);
    fireEvent.click(screen.getByRole('tab', { name: /^Mine/ }));
    expect(screen.getByText(NOT_LOADED)).toBeTruthy();
    act(() => {
      orders.account.setReplaying(false);
    });
    expect(screen.getByText('No fills of yours on this instrument')).toBeTruthy();
  });
});

describe('the ticket states the contract size', () => {
  it('"1 = 0.01 XYZ" when a contract is not one XYZ; nothing when it is', () => {
    expect(contractHint(spec('0.01', 'Future', 'XYZ-20270108'))).toBe('1 = 0.01 XYZ');
    expect(contractHint(spec('0.1', 'Option', 'XYZ-20270105-1030-C'))).toBe('1 = 0.1 XYZ');
    expect(contractHint(spec('1'))).toBeNull();
  });

  it('the future and the perp tickets read differently', () => {
    const { orders } = setup();
    const future = spec('0.01', 'Future', 'XYZ-20270108');
    const { unmount } = render(<TicketPanel orders={orders} instrument={future} />);
    // On its own line under the quantity, not in the label's hint that the
    // compact ticket hides; the input names it.
    const line = screen.getByText('1 = 0.01 XYZ');
    expect(line.className).not.toMatch(/fieldHint/);
    expect(screen.getByLabelText('quantity').getAttribute('aria-describedby')).toContain(line.id);
    unmount();
    render(<TicketPanel orders={orders} instrument={instrument} />);
    expect(screen.queryByText(/1 = /)).toBeNull();
    expect(screen.getByText(/lot 0\.01 · min/)).toBeTruthy();
  });
});

const css = (f: string) => readFileSync(join(process.cwd(), 'src/ui', f), 'utf8');
const block = (text: string, head: string) => {
  const at = text.indexOf(head);
  expect(at).toBeGreaterThanOrEqual(0);
  return text.slice(at, text.indexOf('}', at));
};

describe('touch targets at phone width', () => {
  it('the book side filters are 24 x 24, the pressed look 18 x 20 inside', () => {
    const b = block(css('Book.module.css'), '.viewToggle {');
    expect(b).toMatch(/width: 24px/);
    expect(b).toMatch(/height: 24px/);
    expect(block(css('Book.module.css'), ".viewToggle[aria-pressed='true']::before")).toMatch(
      /inset: 2px 3px/,
    );
  });

  it('wrapped chain column checkboxes stand 24 px apart', () => {
    const c = css('OptionsChain.module.css');
    expect(c).toMatch(/@media \(width < 1440px\) \{\s*\.toggles label \{\s*min-height: 24px;/);
  });
});

describe('the Trade layout never narrows the centre as the window grows', () => {
  const app = css('App.module.css');
  it('compact up to 1563 px: the centre caps at 896 px, the side column takes the rest', () => {
    expect(COMPACT_MAX_PX).toBe(1563);
    expect(app).toMatch(
      /@media \(max-width: 1563px\) \{[^}]*\.body \{\s*grid-template-columns: 32px minmax\(0, 896px\) minmax\(336px, 1fr\);/,
    );
    expect(app).not.toMatch(/max-width: 1280px\) \{\s*\/\*[^*]*\*\/\s*\.body/);
  });

  it('the three columns start where they give the centre the same 896 px', () => {
    const body = block(app, '.body {');
    const cols = /grid-template-columns: 48px minmax\(0, 1fr\) (\d+)px (\d+)px/.exec(body);
    const gap = /gap: (\d+)px/.exec(body);
    const pad = /padding: (\d+)px/.exec(body);
    expect(cols && gap && pad).toBeTruthy();
    const px = (t: string | undefined) => BigInt(t ?? '0');
    const side = px(cols?.[1]) + px(cols?.[2]);
    const centre = BigInt(COMPACT_MAX_PX + 1) - 2n * px(pad?.[1]) - 3n * px(gap?.[1]) - 48n - side;
    expect(centre).toBe(896n);
    // The ticket's compact form follows the same breakpoint.
    expect(css('Trading.module.css')).not.toMatch(/max-width: 1280px/);
  });
});

describe('action columns stay visible and focus is revealed', () => {
  it('the action cells of open orders and positions are sticky at the end', () => {
    const { s, orders } = setup();
    openSession(s, orders);
    act(() => {
      s.emit(openOrder);
    });
    render(<OpenOrders orders={orders} market={market} />);
    const cell = screen.getByLabelText('modify 5001').closest('td');
    expect(cell?.getAttribute('data-sticky')).toBe('end');
    const head = screen.getByText('Actions').closest('th');
    expect(head?.getAttribute('data-sticky')).toBe('end');
    expect(block(css('ui.module.css'), ".table [data-sticky='end'] {")).toMatch(
      /position: sticky;\s*right: 0;\s*background: var\(--bg-panel\)/,
    );
  });

  it('a focused cell scrolls into view and out from under the sticky column', () => {
    const box = document.createElement('div');
    box.style.overflowX = 'auto';
    box.innerHTML =
      '<table><tbody><tr><td><input id="t"></td><td data-sticky="end"><button>Close</button></td></tr></tbody></table>';
    document.body.append(box);
    Object.defineProperty(box, 'scrollWidth', { value: 900 });
    Object.defineProperty(box, 'clientWidth', { value: 600 });
    const input = box.querySelector('input') as HTMLInputElement;
    const sticky = box.querySelector('td[data-sticky]') as HTMLElement;
    const rect = (left: number, width: number) =>
      ({ left, right: left + width, width, top: 0, bottom: 20, height: 20 }) as DOMRect;
    const into = vi.fn();
    input.scrollIntoView = into;
    input.getBoundingClientRect = () => rect(520, 60);
    sticky.getBoundingClientRect = () => rect(540, 60);
    box.getBoundingClientRect = () => rect(0, 600);
    revealFocused(input);
    // Inside its box already: no scrollIntoView, only the sticky cell's 40 px.
    expect(into).not.toHaveBeenCalled();
    // 580 - 540: the 40 px under the sticky cell.
    expect(box.scrollLeft).toBe(40);
    box.remove();
  });

  it('the chain strike sticks to both edges of its scroll box', () => {
    expect(block(css('OptionsChain.module.css'), ".table [data-sticky='both'] {")).toMatch(
      /position: sticky;\s*left: 0;\s*right: 0;/,
    );
  });
});

const withStatus = (status: Status) => ({ ...instrument, status }) as unknown as Instrument;
const SETTLING = 'Instrument settling: no orders.';

describe('triggers on an instrument that is not trading', () => {
  it('settling and expired are closed in the ticket words; halted is not', () => {
    expect(triggerClosed('Settling')).toBe(SETTLING);
    expect(triggerClosed('Expired')).toBe('Instrument expired: no orders.');
    expect(triggerClosed('Halted')).toBeNull();
    expect(triggerClosed('Active')).toBeNull();
  });

  it('the Stop form cannot place on a settling instrument, and says why', () => {
    const { s, orders } = setup();
    openSession(s, orders);
    render(<StopTab orders={orders} instrument={withStatus('Settling')} market={market} />);
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }));
    const place = screen.getByRole<HTMLButtonElement>('button', { name: /^Place/ });
    expect(place.disabled).toBe(true);
    expect(screen.getByText(SETTLING)).toBeTruthy();
  });

  it('on a halted instrument the Stop form still places', () => {
    const { s, orders } = setup();
    openSession(s, orders);
    render(<StopTab orders={orders} instrument={withStatus('Halted')} market={market} />);
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }));
    fireEvent.change(screen.getByLabelText('trigger price'), { target: { value: '900' } });
    fireEvent.change(screen.getByLabelText('trigger quantity'), { target: { value: '1' } });
    expect(screen.getByRole<HTMLButtonElement>('button', { name: /^Place/ }).disabled).toBe(false);
  });

  it('TP/SL is disabled on an expired instrument, titled with the sentence', () => {
    const { s, orders } = setup();
    openSession(s, orders);
    render(<TpSl orders={orders} market={market} instrument={withStatus('Expired')} lots={10n} />);
    const b = screen.getByRole<HTMLButtonElement>('button', { name: /^TP\/SL/ });
    // Focusable, and the reason is its description, not a title.
    expect(b.disabled).toBe(false);
    expect(b.getAttribute('aria-disabled')).toBe('true');
    const why = document.getElementById(b.getAttribute('aria-describedby') ?? '');
    expect(why?.textContent).toBe('Instrument expired: no orders.');
    fireEvent.click(b);
    expect(screen.queryByRole('dialog')).toBeNull();
  });

  it('the TP/SL fields say why Place is off on a settling instrument', () => {
    const { s, orders } = setup();
    openSession(s, orders);
    render(
      <TpSlFields orders={orders} market={market} instrument={withStatus('Settling')} lots={10n} />,
    );
    const place = screen.getByRole<HTMLButtonElement>('button', { name: 'Place TP/SL' });
    expect(place.disabled).toBe(true);
    expect(screen.getByText(SETTLING)).toBeTruthy();
  });

  it('the header shows the status when it is not trading', () => {
    expect(statusLabel({ status: 'Active' })).toBeNull();
    expect(statusLabel({ status: 'Settling' })).toBe('Settling');
    expect(statusLabel({ status: { unknown: 'Odd' } })).toBe('unknown Odd');
  });
});

describe('reconnects back off when every connection faults after its welcome', () => {
  const welcomeMsg = {
    type: 'welcome',
    protocol: 1,
    feed: 1,
    heartbeatMs: 60_000,
    account: 7,
    runId: 'r',
    cashDecimals: 6,
    xyzQuantum: '0.001',
  };
  const start = () => {
    const net = new FakeNet();
    const timers = new FakeTimers();
    timers.randomValue = 1;
    const client = new MarketClient({ url: 'ws://x/ws', token: 't', socket: net.factory, timers });
    client.start();
    return { net, timers, client };
  };
  const cycle = (net: FakeNet, timers: FakeTimers, client: MarketClient) => {
    net.last().open();
    net.last().emit(welcomeMsg);
    net.last().emit({ type: 'bookDelta', instrument: 42 }); // undecodable
    const at = client.nextRetryAt();
    expect(at).not.toBeNull();
    const wait = (at ?? 0) - timers.now();
    timers.advance(wait);
    return wait;
  };

  it('the delay grows to the cap; the fault stays shown', () => {
    const { net, timers, client } = start();
    const waits = Array.from({ length: 8 }, () => cycle(net, timers, client));
    expect(waits).toEqual([1000, 2000, 4000, 8000, 16000, 30000, 30000, 30000]);
    expect(client.lastFault()).toMatch(/^undecodable frame/);
  });

  it('a subscribe answer does not clear a decode fault', () => {
    const { net, client } = start();
    net.last().open();
    net.last().emit(welcomeMsg);
    net.last().emit({ type: 'bookDelta', instrument: 42 });
    expect(client.lastFault()).toMatch(/^undecodable frame/);
    net.last().open();
    net.last().emit(welcomeMsg);
    net.last().emit({ type: 'subscribed', id: 1 });
    expect(client.lastFault()).toMatch(/^undecodable frame/);
  });

  it('a connection healthy for 10 s resets the backoff and the fault', () => {
    const { net, timers, client } = start();
    cycle(net, timers, client);
    cycle(net, timers, client);
    cycle(net, timers, client);
    net.last().open();
    net.last().emit(welcomeMsg);
    timers.advance(10_000);
    expect(client.attempts()).toBe(0);
    expect(client.lastFault()).toBeNull();
    expect(cycle(net, timers, client)).toBe(1000);
  });

  it('the notice words a decode fault, and says recovered once the stream is open', () => {
    expect(faultText('undecodable frame: bad field')).toBe(
      'Market data: a message could not be read (bad field); reconnecting with backoff.',
    );
    expect(faultText('undecodable frame: bad field', true)).toBe(
      'Market data: a message could not be read (bad field); recovered.',
    );
  });

  it('the notice words a stale stream', () => {
    expect(faultText('stale: no message for 3 heartbeat intervals')).toBe(
      'Market data: the stream went quiet (no message for 3 heartbeats); reconnecting with backoff.',
    );
  });

  it('a stream that drops while the run stays live keeps its backoff (fault held)', () => {
    const retry = vi.fn();
    const { rerender } = renderHook(
      ({ down, phase }: { down: boolean; phase: 'live' | null }) => {
        useReconnectOnStart(phase, down, retry, true);
      },
      { initialProps: { down: false, phase: null as 'live' | null } },
    );
    // The status is read only while down: unknown while up, live when down.
    for (const down of [true, false, true, false, true])
      rerender({ down, phase: down ? 'live' : null });
    expect(retry).not.toHaveBeenCalled();
  });

  it('with a fault held, a seal then a start still retries at once', () => {
    const retry = vi.fn();
    const { rerender } = renderHook(
      ({ phase }: { phase: 'live' | 'sealing' | 'starting' | null }) => {
        useReconnectOnStart(phase, true, retry, true);
      },
      { initialProps: { phase: null as 'live' | 'sealing' | 'starting' | null } },
    );
    rerender({ phase: 'sealing' });
    rerender({ phase: 'starting' });
    expect(retry).toHaveBeenCalledTimes(1);
  });

  it('every outage reconnects as soon as the gateway is back, not at the backoff', () => {
    const { net, timers, client } = start();
    const retry = () => {
      client.retryNow();
    };
    const { rerender } = renderHook(
      ({ phase, down }: { phase: 'live' | null; down: boolean }) => {
        useReconnectOnStart(phase, down, retry, persistentFault(client.lastFault()));
      },
      { initialProps: { phase: null as 'live' | null, down: true } },
    );
    net.last().open();
    net.last().emit(welcomeMsg);
    rerender({ phase: null, down: false });
    for (let outage = 1; outage <= 3; outage += 1) {
      // The gateway goes away for 30 s: the socket drops and every retry
      // fails, and so do the status reads (an unknown phase).
      net.last().drop();
      rerender({ phase: null, down: true });
      let seen = net.sockets.length;
      for (let t = 0; t < 30_000; t += 1000) {
        timers.advance(1000);
        if (net.sockets.length > seen) {
          seen = net.sockets.length;
          net.last().drop();
        }
      }
      // Back: the first good read says live, and the client dials at once.
      const before = net.sockets.length;
      rerender({ phase: 'live', down: true });
      expect(net.sockets.length, `outage ${String(outage)}`).toBe(before + 1);
      net.last().open();
      net.last().emit(welcomeMsg);
      rerender({ phase: null, down: false });
      timers.advance(15_000);
    }
  });
});
