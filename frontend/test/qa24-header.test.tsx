// @vitest-environment jsdom
// QA round 24, item 84: the instrument header's stats wrapped to a second
// line that the 48 px header cut (a future kept Mark alone at 1440 px).
// They are now one line that never wraps and takes the free width up to
// the simulated clock; the stats that do not fit drop whole, by priority,
// into a "+n" popover. Also: the settlement window is the instrument's
// (30 min on the live `seconds` preset, B4's), never a constant.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import { fitCount, TopBar } from '../src/ui/Shell';
import { definition, FakeNet, FakeTimers, released } from './fake';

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

const MS = 1_000_000n;
const EXPIRY = BigInt(Date.UTC(2027, 0, 8, 8, 0)) * MS;
const NOW = EXPIRY - 3n * 86_400_000_000_000n;
const FUT = 5;
const PERP = 6;
const OPT = 100;

// Widths as laid out at 1440 px (Geist Mono 12 px, 2 decimals), in px.
const WIDTH: Record<string, number> = {
  Mark: 61,
  Funding: 126,
  Basis: 140,
  Index: 61,
  'Run change': 112,
  Settlement: 216,
  'Run volume': 68,
};
const EXPIRY_WIDTH = { long: 227, short: 126 } as const;
const GAP = 14;
const MORE = 29;

/** The ticker's width the next measurement sees. */
let room = 0;
let observers: { cb: ResizeObserverCallback; observed: Element[] }[] = [];

class FakeResizeObserver {
  private readonly entry: { cb: ResizeObserverCallback; observed: Element[] };
  constructor(cb: ResizeObserverCallback) {
    this.entry = { cb, observed: [] };
    observers.push(this.entry);
  }
  observe(el: Element) {
    this.entry.observed.push(el);
  }
  unobserve() {}
  disconnect() {
    observers = observers.filter((o) => o !== this.entry);
  }
}

const rect = (width: number) =>
  ({
    width,
    height: 0,
    x: 0,
    y: 0,
    top: 0,
    left: 0,
    right: width,
    bottom: 0,
    toJSON: () => ({}),
  }) as DOMRect;

function widthOf(el: HTMLElement): number {
  const label = el.dataset.stat;
  if (label !== undefined) {
    if (label !== 'Expiry') return WIDTH[label] ?? 0;
    const form = el.closest<HTMLElement>('[data-expiry-form]')?.dataset.expiryForm;
    return form === 'short' ? EXPIRY_WIDTH.short : EXPIRY_WIDTH.long;
  }
  if (el.className.includes('gapProbe')) return GAP;
  if (el.tagName === 'BUTTON' && /\bmore\b|_more_/.test(el.className)) return MORE;
  if (/_ticker_|\bticker\b/.test(el.className)) return room;
  return 0;
}

beforeEach(() => {
  observers = [];
  room = 0;
  vi.stubGlobal('ResizeObserver', FakeResizeObserver);
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (
    this: HTMLElement,
  ) {
    return rect(widthOf(this));
  });
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function clients() {
  const net = new FakeNet();
  const options = { url: 'u', token: 't', socket: net.factory, timers: new FakeTimers() };
  const market = new MarketClient(options);
  const orders = new OrdersClient(options);
  market.start();
  const ms = net.last();
  orders.start();
  ms.open();
  ms.emit(welcome);
  return { market, orders, ms };
}

const at = (feedSeq: number) => ({ ...released(feedSeq), releaseT: String(NOW) });

/** A future (30 min settlement window, as the live preset), the perpetual and an option. */
function market() {
  const c = clients();
  c.ms.emit(
    definition(FUT, 'XYZ-20270108', 'Future', 1, {
      tick: '0.01',
      lot: '1',
      expiry: String(EXPIRY),
      settlementWindow: String(1_800_000n * MS),
    }),
  );
  c.ms.emit(definition(PERP, 'XYZ-PERP', 'Perpetual', 2, { tick: '0.01', lot: '1' }));
  c.ms.emit(
    definition(OPT, 'XYZ-20270108-1000-C', 'Option', 3, {
      tick: '0.05',
      lot: '1',
      contractSize: '0.1',
      expiry: String(EXPIRY),
      strike: '1000',
      putCall: 'Call',
      settlementWindow: String(1_800_000n * MS),
    }),
  );
  for (const id of [FUT, PERP, OPT]) c.market.watchInstrument(id);
  c.market.watch('reference');
  c.ms.emit({
    type: 'bookSnapshot',
    ...at(2),
    instrument: FUT,
    instSeq: '1',
    part: 0,
    lastPart: true,
    levels: [],
  });
  return c;
}

function header(c: ReturnType<typeof clients>, id: number | null) {
  act(() => {
    render(
      <TopBar
        market={c.market}
        orders={c.orders}
        selected={id}
        onSelect={() => undefined}
        phase="live"
      />,
    );
  });
}

/** Every ResizeObserver callback, as the browser calls them on a resize. */
function resize(width: number) {
  room = width;
  act(() => {
    for (const o of observers) o.cb([], o as unknown as ResizeObserver);
  });
}

const ticker = () => document.querySelector('header [data-expiry-form]') as HTMLElement;
const stats = () => [...ticker().querySelectorAll<HTMLElement>(':scope > [data-stat]')];
const shown = () =>
  stats()
    .filter((s) => !s.className.includes('dropped'))
    .map((s) => s.dataset.stat);
const dropped = () =>
  stats()
    .filter((s) => s.className.includes('dropped'))
    .map((s) => s.dataset.stat);
const more = () => ticker().querySelector('button') as HTMLButtonElement;
const moreShown = () => !more().className.includes('dropped');

describe('84: fitCount drops whole stats from the end, with room for the "+n" button', () => {
  it('all that fit, with no button', () => {
    expect(fitCount([10, 20, 30], 5, 70, 8)).toEqual({ shown: 3, more: false });
    // Exactly the room, and a sub-pixel rounding over it, fit.
    expect(fitCount([10, 20, 30], 5, 69.995, 8)).toEqual({ shown: 3, more: false });
  });
  it('the last shown give way to the button', () => {
    // 10 + 5 + 20 = 35 fit; the button needs 5 + 8 more: 48 > 40.
    expect(fitCount([10, 20, 30], 5, 40, 8)).toEqual({ shown: 1, more: true });
    expect(fitCount([10, 20, 30], 5, 48, 8)).toEqual({ shown: 2, more: true });
  });
  it('the button alone, or nothing when even it does not fit (never cut)', () => {
    expect(fitCount([10, 20], 5, 9, 8)).toEqual({ shown: 0, more: true });
    expect(fitCount([10, 20], 5, 7, 8)).toEqual({ shown: 0, more: false });
    expect(fitCount([], 5, 0, 8)).toEqual({ shown: 0, more: false });
  });
});

describe('84: the instrument header keeps whole stats on one line', () => {
  it('a future at 1440 px keeps Mark, Expiry, Basis and Index; the rest in "+3"', () => {
    const c = market();
    header(c, FUT);
    // Priority order: the order the narrow header keeps them in.
    expect(stats().map((s) => s.dataset.stat)).toEqual([
      'Mark',
      'Expiry',
      'Basis',
      'Index',
      'Run change',
      'Settlement',
      'Run volume',
    ]);
    resize(478);
    expect(shown()).toEqual(['Mark', 'Expiry', 'Basis', 'Index']);
    expect(dropped()).toEqual(['Run change', 'Settlement', 'Run volume']);
    // The day alone: the full date and time would cost two stats here.
    expect(ticker().dataset.expiryForm).toBe('short');
    expect(moreShown()).toBe(true);
    expect(more().textContent).toBe('+3');
    expect(more().getAttribute('aria-label')).toBe('3 more: Run change, Settlement, Run volume');
    expect(more().title).toBe('Also: Run change, Settlement, Run volume');
  });

  it('the full expiry when it costs no stat, and every stat with room for all', () => {
    const c = market();
    header(c, FUT);
    resize(700);
    expect(shown()).toEqual(['Mark', 'Expiry', 'Basis', 'Index', 'Run change']);
    expect(ticker().dataset.expiryForm).toBe('long');
    resize(1000);
    expect(dropped()).toEqual([]);
    expect(ticker().dataset.expiryForm).toBe('long');
    expect(moreShown()).toBe(false);
  });

  it('the perpetual at 1440 px keeps Mark, Funding, Index and Run change at the least', () => {
    const c = market();
    header(c, PERP);
    expect(stats().map((s) => s.dataset.stat)).toEqual([
      'Mark',
      'Funding',
      'Index',
      'Run change',
      'Run volume',
    ]);
    resize(507);
    expect(dropped()).toEqual([]);
    resize(445);
    expect(shown()).toEqual(['Mark', 'Funding', 'Index', 'Run change']);
    expect(more().textContent).toBe('+1');
  });

  it('an option keeps its stats, in their order', () => {
    const c = market();
    header(c, OPT);
    expect(stats().map((s) => s.dataset.stat)).toEqual([
      'Mark',
      'Index',
      'Run change',
      'Run volume',
    ]);
    resize(220);
    expect(shown()).toEqual(['Mark', 'Index']);
  });

  it('no room even for the button: nothing shown, nothing cut', () => {
    const c = market();
    header(c, FUT);
    resize(20);
    expect(shown()).toEqual([]);
    expect(moreShown()).toBe(false);
  });

  it('measures the line, every stat and the button; a tick moves nothing', () => {
    const c = market();
    header(c, FUT);
    resize(478);
    const observed = observers.flatMap((o) => o.observed);
    expect(observed).toContain(ticker());
    for (const s of stats()) expect(observed).toContain(s);
    expect(observed).toContain(more());
    const before = stats().map(
      (s) => `${s.className}|${(s.lastElementChild as HTMLElement).style.minWidth}`,
    );
    act(() => {
      c.ms.emit({
        type: 'mark',
        ...at(3),
        instrument: FUT,
        instSeq: '2',
        eventT: String(NOW),
        value: '1001.254',
      });
      c.ms.emit({
        type: 'mark',
        ...at(4),
        instrument: FUT,
        instSeq: '3',
        eventT: String(NOW),
        value: '998.7',
      });
    });
    expect(
      stats().map((s) => `${s.className}|${(s.lastElementChild as HTMLElement).style.minWidth}`),
    ).toEqual(before);
  });

  it('"+n" is a button: it opens the hidden stats, Escape closes and gives focus back', () => {
    const c = market();
    header(c, FUT);
    resize(478);
    const b = more();
    expect(b.tagName).toBe('BUTTON');
    expect(b.getAttribute('aria-expanded')).toBe('false');
    b.focus();
    fireEvent.click(b);
    expect(b.getAttribute('aria-expanded')).toBe('true');
    const dialog = screen.getByRole('dialog', { name: 'more instrument stats' });
    const inPanel = [...dialog.querySelectorAll<HTMLElement>('[data-stat]')].map(
      (s) => s.dataset.stat,
    );
    expect(inPanel).toEqual(['Run change', 'Settlement', 'Run volume']);
    expect(dialog.textContent).toContain('Cash · index TWAP, last 30 min');
    fireEvent.keyDown(document, { key: 'Escape' });
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(document.activeElement).toBe(b);
    expect(b.getAttribute('aria-expanded')).toBe('false');
  });
});

describe('84: the stats take the free width up to the clock', () => {
  const css = readFileSync(join(__dirname, '../src/ui/App.module.css'), 'utf8');
  const rule = (sel: string) => css.split(`\n${sel} {`)[1]?.split('\n}')[0] ?? '';

  it('one line that never wraps, growing from nothing (no intrinsic width)', () => {
    expect(rule('.ticker')).toMatch(/flex: 1 1 0;/);
    expect(rule('.ticker')).toMatch(/flex-wrap: nowrap;/);
    expect(rule('.ticker')).toMatch(/min-width: 0;/);
    expect(rule('.ticker')).toMatch(/overflow: hidden;/);
    expect(rule('.ticker')).not.toMatch(/row-gap/);
    expect(css).not.toMatch(/\.ticker::before/);
    expect(rule('.quote')).toMatch(/flex: 1 1 0;/);
    // A dropped stat is out of the flow and invisible, still measurable.
    expect(rule('.ticker > .dropped')).toMatch(/position: absolute;[\s\S]*visibility: hidden;/);
  });

  it('no spacer beside the instrument header; the other screens keep it', () => {
    const c = market();
    header(c, FUT);
    const bar = document.querySelector('header') as HTMLElement;
    expect(bar.querySelector('[class*="spacer"]')).toBeNull();
    cleanup();
    header(c, null);
    expect(document.querySelector('header [class*="spacer"]')).not.toBeNull();
  });
});

describe("84: the settlement window is the instrument's", () => {
  it('30 min on the live preset (B4), from the definition, in the stat and its title', () => {
    const c = market();
    header(c, FUT);
    const s = stats().find((e) => e.dataset.stat === 'Settlement') as HTMLElement;
    expect(s.textContent).toBe('SettlementCash · index TWAP, last 30 min');
    expect(s.title).toContain('in the last 30 min before it');
    // The rule the server uses: B4's window, which `seconds` keeps.
    const rfull = readFileSync(
      join(__dirname, '../../crates/xynthex-scenarios/src/rfull.rs'),
      'utf8',
    );
    const b4 = rfull.split('pub fn b4(seed: u64) -> Self {')[1]?.split('\n    }\n')[0] ?? '';
    expect(b4).toMatch(/window: SimDuration\(30 \* MIN\.0\),/);
    const seconds =
      rfull.split('pub fn seconds(seed: u64, seconds: u64) -> Self {')[1]?.split('\n    }\n')[0] ??
      '';
    expect(seconds).toMatch(/\.\.Self::b4\(seed\)/);
    expect(seconds).not.toMatch(/window:/);
  });
});
