// @vitest-environment jsdom
// The fitted ladder scrolls through the whole book, each side in its own
// pane, with the middle row between them always there, and draws no more
// rows than its panes show and a few past each end.
import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { readFileSync } from 'node:fs';

import { MarketClient } from '../src/client/market';
import { Ladder, OVERSCAN, OVERSCAN_AT_BEST } from '../src/ui/Ladder';
import { definition, FakeNet, FakeTimers, released } from './fake';

/** An observer that reports each box once as it starts. */
class ReportOnce {
  constructor(private readonly report: () => void) {}
  observe() {
    this.report();
  }
  unobserve() {
    return undefined;
  }
  disconnect() {
    return undefined;
  }
}

const DEEP = 250;
/** Panes of 108 px: five rows of 20 px. */
const SHOWN = 5;

beforeEach(() => {
  vi.stubGlobal('ResizeObserver', ReportOnce);
  vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(108);
});
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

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

/** A book of `deep` levels a side: bids from 2999 down, asks from 3001 up, 100 lots each. */
function book(deep = DEEP) {
  const net = new FakeNet();
  const timers = new FakeTimers();
  const client = new MarketClient({
    url: 'u',
    token: 't',
    socket: net.factory,
    timers,
  });
  client.start();
  let ms = net.last();
  ms.open();
  ms.emit(welcome);
  const levels: object[] = [];
  for (let k = 1; k <= deep; k++) {
    levels.push({ side: 'bid', price: String(3000 - k), qty: '100' });
    levels.push({ side: 'ask', price: String(3000 + k), qty: '100' });
  }
  const fill = () => {
    ms.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
    client.watchInstrument(42);
    ms.emit({
      type: 'bookSnapshot',
      ...released(2),
      instrument: 42,
      instSeq: '1',
      part: 0,
      lastPart: true,
      levels,
    });
  };
  fill();
  let seq = 1;
  return {
    store: client.store,
    /** Another run: its welcome drops the book, and the same one comes again. */
    newRun: (between: () => void) => {
      act(() => {
        ms.drop();
        timers.advance(30_000);
        ms = net.last();
        ms.open();
        ms.emit({ ...welcome, runId: 'r2' });
      });
      between();
      act(fill);
    },
    delta: (side: string, price: number, qty: number) => {
      seq += 1;
      act(() => {
        ms.emit({
          type: 'bookDelta',
          ...released(2 + seq),
          instrument: 42,
          instSeq: String(seq),
          levels: [{ side, price: String(price), qty: String(qty) }],
        });
      });
    },
  };
}
const scroller = (side: 'asks' | 'bids') => screen.getByRole('group', { name: side });
/** The ticks of the levels drawn of a side, from the top. */
const drawn = (side: 'asks' | 'bids') =>
  within(scroller(side))
    .getAllByRole('button')
    .map((b) => b.dataset.level?.split(' ')[1]);
const scroll = (side: 'asks' | 'bids', levels: number) => {
  const pane = scroller(side);
  pane.scrollTop = (side === 'asks' ? -20 : 20) * levels;
  fireEvent.scroll(pane);
};
const show = (b: ReturnType<typeof book>, props: object = {}) =>
  render(
    <Ladder
      store={b.store}
      id={42}
      fit
      onPick={() => undefined}
      middle={<p>the middle row</p>}
      {...props}
    />,
  );

describe('the fitted ladder', () => {
  it('scrolls to the last of 250 levels a side and back, and draws only those in view', () => {
    show(book());
    const most = SHOWN + 2 * OVERSCAN;
    expect(drawn('bids')).toEqual(
      Array.from({ length: SHOWN + OVERSCAN_AT_BEST }, (_, k) => String(2999 - k)),
    );
    // The best ask is the last row, by the middle one.
    expect(drawn('asks').at(-1)).toBe('3001');
    scroll('bids', 100);
    expect(drawn('bids')).toContain('2899');
    expect(drawn('bids')).toContain('2895');
    expect(drawn('bids').length).toBe(most);
    // The other side and the middle row stay.
    expect(drawn('asks').at(-1)).toBe('3001');
    expect(screen.getByText('the middle row')).toBeDefined();
    scroll('bids', DEEP - SHOWN);
    expect(drawn('bids').at(-1)).toBe('2750');
    scroll('asks', DEEP - SHOWN);
    expect(drawn('asks')[0]).toBe('3250');
    expect(drawn('asks').length).toBeLessThanOrEqual(most);
    // The room of the whole book, whatever is drawn.
    const rows = scroller('bids').firstElementChild as HTMLElement;
    expect(rows.style.paddingTop).toBe(`${String(20 * (DEEP - drawn('bids').length))}px`);
    expect(rows.style.paddingBottom).toBe('0px');
    fireEvent.click(screen.getByRole('button', { name: 'Best bid' }));
    expect(scroller('bids').scrollTop).toBe(0);
    expect(drawn('bids')[0]).toBe('2999');
    expect(screen.queryByRole('button', { name: 'Best bid' })).toBeNull();
    expect(screen.getByRole('button', { name: 'Best ask' })).toBeDefined();
  });

  it('comes to rest on whole rows', () => {
    show(book());
    for (const [side, at, rest] of [
      ['bids', 2011, 2020],
      ['asks', -2009, -2000],
      ['bids', 2000, 2000],
    ] as const) {
      const pane = scroller(side);
      pane.scrollTop = at;
      fireEvent(pane, new Event('scrollend'));
      expect(pane.scrollTop).toBe(rest);
    }
  });

  it('gives the running total of a level from the best one, though those between are not drawn', () => {
    show(book());
    scroll('bids', 100);
    const row = screen.getByRole('button', { name: /^bid 1,449\.50:/ }).closest('tr');
    // The level 101 of 100 lots of 0.01.
    expect(row?.cells[2]?.textContent).toBe('101.00');
  });

  it('starts at the best levels of another view', () => {
    const b = book();
    const at = (props: object) => (
      <Ladder store={b.store} id={42} fit onPick={() => undefined} {...props} />
    );
    const { rerender } = render(at({}));
    scroll('bids', 100);
    expect(drawn('bids')[0]).not.toBe('2999');
    rerender(at({ show: 'bids' }));
    expect(drawn('bids')[0]).toBe('2999');
    expect(scroller('bids').scrollTop).toBe(0);
    expect(screen.queryByRole('group', { name: 'asks' })).toBeNull();
    scroll('bids', 100);
    rerender(at({ show: 'bids', group: 5n }));
    expect(drawn('bids')[0]).toBe('2995');
  });

  it('starts at the best levels of a view left scrolled, with no scroll in between', () => {
    const b = book();
    const at = (props: object) => (
      <Ladder store={b.store} id={42} fit onPick={() => undefined} {...props} />
    );
    const { rerender } = render(at({}));
    scroll('bids', 100);
    scroll('asks', 100);
    rerender(at({ group: 5n }));
    rerender(at({}));
    expect(scroller('bids').scrollTop).toBe(0);
    expect(drawn('bids')[0]).toBe('2999');
    expect(drawn('asks').at(-1)).toBe('3001');
    expect(screen.queryByRole('button', { name: 'Best bid' })).toBeNull();
    expect(screen.queryByRole('button', { name: 'Best ask' })).toBeNull();
  });

  it('starts at the best levels of the book of a new run', () => {
    const b = book();
    show(b);
    scroll('bids', 100);
    b.newRun(() => {
      expect(screen.getByText(/^No book yet/)).toBeDefined();
    });
    expect(scroller('bids').scrollTop).toBe(0);
    expect(drawn('bids')[0]).toBe('2999');
    expect(screen.queryByRole('button', { name: 'Best bid' })).toBeNull();
  });

  it('keeps to the levels there are when the book gets thinner than the scroll', () => {
    const b = book(20);
    show(b);
    scroll('bids', 15);
    expect(drawn('bids').at(-1)).toBe('2980');
    for (let p = 2980; p < 2990; p++) b.delta('bid', p, 0);
    expect(drawn('bids')).toHaveLength(10);
    expect(drawn('bids').at(-1)).toBe('2990');
  });

  it('goes to the first and the last level of the book with Home and End', () => {
    show(book());
    const best = screen.getByRole('button', { name: /^bid 1,499\.50:/ });
    act(() => {
      best.focus();
    });
    fireEvent.keyDown(best, { key: 'End' });
    expect((document.activeElement as HTMLElement).dataset.level).toBe('bid 2750');
    fireEvent.keyDown(document.activeElement as HTMLElement, { key: 'Home' });
    expect((document.activeElement as HTMLElement).dataset.level).toBe('ask 3250');
    // One Tab stop in all.
    const stops = [...document.querySelectorAll<HTMLElement>('button[data-level]')];
    expect(stops.filter((e) => e.tabIndex === 0).map((e) => e.dataset.level)).toEqual(['ask 3250']);
  });

  it('measures the bars against the levels in view', () => {
    const b = book();
    b.delta('bid', 2800, 1000);
    // Drawn past the pane's edge, and not in view at the best levels.
    b.delta('bid', 2992, 1000);
    const { container } = show(b, { bars: 'level' });
    const width = (level: string) =>
      container
        .querySelector(`[data-level="${level}"]`)
        ?.closest('tr')
        ?.style.getPropertyValue('--w');
    expect(width('bid 2999')).toBe('70%');
    scroll('bids', 197);
    expect(width('bid 2800')).toBe('70%');
    expect(width('bid 2799')).toBe('7%');
    scroll('bids', 0);
    expect(width('bid 2999')).toBe('70%');
  });

  it('takes the keyboard to scroll where no level can be picked', () => {
    show(book(), { onPick: undefined });
    expect(scroller('bids').tabIndex).toBe(0);
    cleanup();
    show(book());
    expect(scroller('bids').hasAttribute('tabindex')).toBe(false);
  });

  it('lays the asks from the foot up, and prints without the room of the rows not drawn', () => {
    const css = readFileSync('src/ui/Book.module.css', 'utf8');
    expect(css).toMatch(/\.sideScroll\[data-side='ask'\] \{\s*flex-direction: column-reverse;/);
    const print = css.slice(css.indexOf('@media print'));
    expect(print).toMatch(/\.sideRows \{\s*padding: 0 !important;/);
    expect(print).toMatch(/\.sideScroll \{\s*max-height: none !important;/);
  });
});
