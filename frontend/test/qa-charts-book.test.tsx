// @vitest-environment jsdom
// QA batch (charts and book): the ladder's bars, the chain's selected
// cell, the smile's legend, and the candle chart's order tags, change and
// MACD axis labels.
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import { BOOK_PREFS_KEY, readBookPrefs, writeBookPrefs } from '../src/ui/bookPrefs';
import { changeText, orderTagSpot } from '../src/ui/chart/CandleChart';
import { depthSizeAxis, priceAxis, tickLabelsClearOf } from '../src/ui/chart/geometry';
import { BAR_MAX_PERCENT, BAR_SCALE_STEP_MS, barWidth, holdScale, Ladder } from '../src/ui/Ladder';
import { CompactChain } from '../src/ui/OptionsChain';
import { OrderBook } from '../src/ui/OrderBook';
import { fromMid, publishedFromWire, showMidPrice, type Lots, type Ticks } from '../src/units';
import { definition, FakeNet, FakeTimers, forward, released, type FakeSocket } from './fake';

afterEach(() => {
  cleanup();
  localStorage.clear();
});

const css = (file: string) => readFileSync(join(__dirname, '../src/ui', file), 'utf8');
const ruleOf = (text: string, selector: string) =>
  new RegExp(`${selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')} \\{([^}]*)\\}`).exec(text)?.[1] ??
  '';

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
const lvl = (side: string, price: number, qty: number) => ({
  side,
  price: String(price),
  qty: String(qty),
});
const subscribes = (s: FakeSocket) =>
  (s.sent as { type: string; id: number; instruments?: number[] }[]).filter(
    (m) => m.type === 'subscribe',
  );

function connected(scope: 'all' | 'definitions') {
  const net = new FakeNet();
  const client = new MarketClient({
    url: 'u',
    token: 't',
    socket: net.factory,
    timers: new FakeTimers(),
  });
  client.start();
  const s = net.last();
  s.open();
  s.emit(welcome);
  client.watch(scope);
  s.emit({ type: 'definitionsEnd', id: subscribes(s)[0]?.id ?? 0, defSeq: '0' });
  return { net, client, s };
}

/** A perpetual whose book is mostly 10 lot levels, as the simulator's. */
function simBook() {
  const c = connected('all');
  c.s.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
  c.s.emit({
    type: 'bookDelta',
    ...released(2),
    instrument: 42,
    instSeq: '1',
    levels: [
      lvl('bid', 2000, 10),
      lvl('bid', 1999, 10),
      lvl('bid', 1998, 40),
      lvl('ask', 2001, 10),
      lvl('ask', 2002, 20),
    ],
  });
  return c;
}

const widths = () =>
  [...screen.getByLabelText('depth ladder').querySelectorAll<HTMLElement>('tbody tr')].map((r) =>
    r.style.getPropertyValue('--w'),
  );

describe('ladder bars (owner request L)', () => {
  it('scale: the reference draws 70%, never more, and a thin book still shows bars', () => {
    expect(BAR_MAX_PERCENT).toBe(70n);
    expect(barWidth(40n as Lots, 40n as Lots)).toBe('70%');
    expect(barWidth(10n as Lots, 40n as Lots)).toBe('17%');
    expect(barWidth(1n as Lots, 1000n as Lots)).toBe('0%');
    expect(barWidth(5n as Lots, 0n as Lots)).toBe('0%');
  });

  it('scale: a larger level is held after it leaves, then let down a tenth a step, never below the largest shown', () => {
    const a = holdScale(null, 100n as Lots, 0);
    expect(a.lots).toBe(100n);
    // The 100 lot level went: held while the step has not passed (no bar rescales).
    const b = holdScale(a, 10n as Lots, BAR_SCALE_STEP_MS - 1);
    expect(b).toBe(a);
    // Two steps later: 100 * 0.9 * 0.9.
    expect(holdScale(a, 10n as Lots, 2 * BAR_SCALE_STEP_MS).lots).toBe(81n);
    // Long after: down to the largest shown, not past it.
    expect(holdScale(a, 10n as Lots, 1_000 * BAR_SCALE_STEP_MS).lots).toBe(10n);
    // A larger level is taken at once.
    expect(holdScale(a, 150n as Lots, 1).lots).toBe(150n);
  });

  it('Size: each level against the largest of both sides; Total: the running totals, stepping', () => {
    const { client } = simBook();
    const view = render(<Ladder store={client.store} id={42} now={() => 0} />);
    // Asks (outermost first), then bids: 20 and 10 asks, 10, 10, 40 bids.
    expect(widths()).toEqual(['35%', '17%', '17%', '17%', '70%']);
    view.rerender(<Ladder store={client.store} id={42} bars="cumulative" now={() => 0} />);
    // Totals 30 and 10 asks, 10, 20, 60 bids, against 60.
    expect(widths()).toEqual(['35%', '11%', '11%', '23%', '70%']);
  });

  it('a delta that shrinks the largest level keeps the other bars as they were', () => {
    const { client, s } = simBook();
    let t = 0;
    render(<Ladder store={client.store} id={42} now={() => t} />);
    act(() => {
      t = 10;
      s.emit({
        type: 'bookDelta',
        ...released(3),
        instrument: 42,
        instSeq: '2',
        levels: [lvl('bid', 1998, 12)],
      });
    });
    // Held at 40: 12 lots is 21%, the 10 lot levels stay 17%.
    expect(widths()).toEqual(['35%', '17%', '17%', '17%', '21%']);
  });

  it('marks a level holding your order on its row (the bar is outlined), beside the dot', () => {
    const { client } = simBook();
    render(<Ladder store={client.store} id={42} own={{ bid: [1999n as Ticks], ask: [] }} />);
    const rows = [...screen.getByLabelText('depth ladder').querySelectorAll('tbody tr')];
    expect(rows.map((r) => r.getAttribute('data-own'))).toEqual([
      'false',
      'false',
      'false',
      'true',
      'false',
    ]);
    const book = css('Book.module.css');
    expect(ruleOf(book, ".table tr[data-own='true'] > td:last-child::before")).toMatch(
      /box-shadow: inset 0 0 0 1px var\(--tone\)/,
    );
  });

  it('the bar is thinner than the row, from the size side, and the hover keeps it', () => {
    const book = css('Book.module.css');
    const bar = ruleOf(book, '.ask > td:last-child::before');
    expect(bar).toMatch(/top: var\(--space-2\)/);
    expect(bar).toMatch(/bottom: var\(--space-2\)/);
    expect(bar).toMatch(/right: 0/);
    expect(bar).toMatch(/width: var\(--w\)/);
    expect(bar).toMatch(/border-radius: var\(--radius-xs\)/);
    expect(ruleOf(book, '.table tr:hover')).toMatch(/background-color:/);
  });

  it('BARS: Size | Total in the book, with the scale in words, kept across reloads', () => {
    const { client } = simBook();
    const view = render(<OrderBook store={client.store} id={42} />);
    // The book is fitted at every size (QA 57): the Size and Total heads are the switch,
    // the scale in words in the pressed one's title.
    const size = screen.getByRole('button', { name: /^Size/ });
    const total = screen.getByRole('button', { name: /^Total/ });
    expect(size.getAttribute('aria-pressed')).toBe('true');
    expect(size.title).toMatch(/: max 0\.40 = 70%/);
    fireEvent.click(total);
    expect(total.getAttribute('aria-pressed')).toBe('true');
    expect(total.title).toMatch(/: max 0\.60 = 70%/);
    expect(localStorage.getItem(BOOK_PREFS_KEY)).toBe('{"bars":"cumulative"}');
    view.unmount();
    render(<OrderBook store={client.store} id={42} />);
    expect(screen.getByRole('button', { name: /^Total/ }).getAttribute('aria-pressed')).toBe(
      'true',
    );
  });

  it('book prefs: an unknown or unreadable value is the default', () => {
    expect(readBookPrefs(null).bars).toBe('level');
    expect(readBookPrefs({ getItem: () => '{"bars":"other"}' }).bars).toBe('level');
    expect(readBookPrefs({ getItem: () => 'not json' }).bars).toBe('level');
    expect(() => {
      writeBookPrefs(
        {
          setItem: () => {
            throw new Error('full');
          },
        },
        { bars: 'cumulative' },
      );
    }).not.toThrow();
  });

  it('the depth chart keeps its 98 px in a short column (the ladder gives up rows)', () => {
    const book = css('Book.module.css');
    const depth = /\n\.depth \{([^}]*)\}/.exec(book)?.[1] ?? '';
    expect(depth).toMatch(/flex: none/);
    expect(depth).toMatch(/height: 98px/);
    expect(ruleOf(book, '.imbalance')).toMatch(/flex: none/);
  });
});

describe('options chain (QA 20, 21)', () => {
  const EXPIRY = '1806048000000000000';
  const opt = (id: number, strike: string, pc: string) =>
    definition(id, `XYZ-20270326-${strike}-${pc[0] ?? ''}`, 'Option', 1, {
      expiry: EXPIRY,
      strike,
      putCall: pc,
    });

  it('the selection box is on the MARK cell that was clicked, not on the ask', () => {
    const { client, s } = connected('all');
    for (const [id, k, pc] of [
      [10, '1000', 'Call'],
      [11, '1000', 'Put'],
    ] as const)
      s.emit(opt(id, k, pc));
    const orders = new OrdersClient({
      url: 'u',
      token: 't',
      socket: new FakeNet().factory,
      timers: new FakeTimers(),
    });
    render(
      <CompactChain
        market={client}
        orders={orders}
        expiry={BigInt(EXPIRY)}
        selected={10}
        onSelect={() => undefined}
        onTrade={() => undefined}
      />,
    );
    act(() => {
      client.watch('reference');
      s.emit(forward(EXPIRY, '1000'));
      for (const i of [10, 11])
        s.emit({
          type: 'bookSnapshot',
          ...released(4),
          instrument: i,
          instSeq: '1',
          part: 0,
          lastPart: true,
          levels: [lvl('bid', 26, 1), lvl('ask', 27, 1)],
        });
    });
    const mark = document.querySelector('[data-mark-of="10"]');
    expect(mark).not.toBeNull();
    const boxed = [...document.querySelectorAll('td')].filter((td) =>
      td.className.includes('selectedCell'),
    );
    expect(boxed).toHaveLength(1);
    expect(boxed[0]?.contains(mark)).toBe(true);
  });

  it('the smile legend draws OTM puts as the chart does: a ring, as the calls', () => {
    const chain = css('OptionsChain.module.css');
    const both = ruleOf(chain, ".swatch[data-kind='calls'],\n.swatch[data-kind='puts']");
    expect(both).toMatch(/border-radius: 50%/);
    expect(both).toMatch(/background: var\(--bg-panel\)/);
    // Its own rule (after a closing brace, not the shared selector list): the red ring.
    const puts = /\}\n\.swatch\[data-kind='puts'\] \{([^}]*)\}/.exec(chain)?.[1] ?? '';
    expect(puts).toMatch(/border-color: var\(--sell-default\)/);
  });
});

describe('candle chart (QA 14, 31)', () => {
  it('an order out of the range gets a tag at the edge it is beyond, in the pane', () => {
    expect(orderTagSpot(120, 300)).toEqual({ y: 120, edge: null });
    expect(orderTagSpot(-400, 300)).toEqual({ y: 12, edge: 'above' });
    expect(orderTagSpot(900, 300)).toEqual({ y: 288, edge: 'below' });
  });

  it('the readout gives the change from the bar before, signed, with its percent', () => {
    const tick = publishedFromWire('0.01');
    expect(changeText(99547n as Ticks, 99515n as Ticks, tick)).toBe('+0.32 (+0.03%)');
    expect(changeText(99515n as Ticks, 99547n as Ticks, tick)).toBe('−0.32 (−0.03%)');
    expect(changeText(99515n as Ticks, 99515n as Ticks, tick)).toBe('0.00 (0.00%)');
  });

  it('a MACD tick label at the pane edge is left out, not cut', () => {
    const at = (p: number) => 100 - p * 100;
    const o = { tagPx: 17, clearPx: 13, mid: 50, height: 100, edgePx: 7 };
    // -1.00 is at y 200 (past the foot), 0.97 at y 3 (in the top 7 px).
    expect(tickLabelsClearOf([0.97, 0.5, -1], at, [], o, 2)).toEqual(['', '0.50', '']);
  });
});

describe('depth chart axes (owner request: the price levels visible)', () => {
  const s = { tick: 0.25, lot: 1 };

  it('price axis: 5 to 7 marks on a 1, 2, 2.5 or 5 x 10^n step of whole ticks, the domain half a step wider', () => {
    const a = priceAxis(995.25, 998.25, s);
    expect(a?.step).toBe(0.5);
    expect(a?.decimals).toBe(1);
    expect(a?.marks.map((m) => m.at)).toEqual([995.5, 996, 996.5, 997, 997.5, 998]);
    expect(a?.marks.map((m) => m.ticks)).toEqual([3982, 3984, 3986, 3988, 3990, 3992]);
    expect(a?.domain).toEqual([995, 998.5]);
    // A 0.5 tick never gets a 0.25 or 2.5 step that is not whole ticks.
    const half = priceAxis(990, 1010, { tick: 0.5, lot: 1 });
    expect(half?.step).toBe(5);
    expect(half?.marks.length).toBeLessThanOrEqual(7);
  });

  it('size axis: nice marks to a twentieth above the deepest total (88: 20 to 100)', () => {
    expect(depthSizeAxis(88, s)).toEqual({ top: 100, step: 20, marks: [20, 40, 60, 80, 100] });
    expect(depthSizeAxis(0, s)).toBeNull();
  });

  it('the mid and the distance to it, exact', () => {
    const tick = publishedFromWire('0.25');
    expect(showMidPrice(3986n as Ticks, 3988n as Ticks, tick)).toBe('996.75');
    expect(showMidPrice(3986n as Ticks, 3989n as Ticks, tick)).toBe('996.875');
    const m = fromMid(3984n as Ticks, 3986n + 3988n, tick);
    expect(m).toEqual({ away: '0.75', side: 'below', bps: '7.5' });
  });
});
