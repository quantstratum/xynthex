// @vitest-environment jsdom
// The fitted ladder scrolls through the whole book, each side in its own
// pane, with the middle row between them always there, and draws no more
// rows than its panes show and a few past each end.
import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { readFileSync } from 'node:fs';

import { MarketClient } from '../src/client/market';
import { Ladder, OVERSCAN, OVERSCAN_AT_BEST, SCROLL_REST_MS } from '../src/ui/Ladder';
import { CLICK_WAIT_MS } from '../src/ui/press';
import { installReveal } from '../src/ui/reveal';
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
    /** Levels in one message. */
    deltas: (levels: readonly { side: string; price: number; qty: number }[]) => {
      seq += 1;
      act(() => {
        ms.emit({
          type: 'bookDelta',
          ...released(2 + seq),
          instrument: 42,
          instSeq: String(seq),
          levels: levels.map((l) => ({
            side: l.side,
            price: String(l.price),
            qty: String(l.qty),
          })),
        });
      });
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

/** A scroll that came to rest there. */
const rest = (side: 'asks' | 'bids', levels: number) => {
  scroll(side, levels);
  fireEvent(scroller(side), new Event('scrollend'));
};
/** The ticks of the levels a pane shows at its scroll, from the best one. */
const inView = (side: 'asks' | 'bids') => {
  const pane = scroller(side);
  const room = pane.firstElementChild as HTMLElement;
  const rows = side === 'asks' ? drawn(side).reverse() : drawn(side);
  const nearer = side === 'asks' ? room.style.paddingBottom : room.style.paddingTop;
  const start = [...Array(DEEP).keys()].findIndex((n) => nearer === `${String(20 * n)}px`);
  const from = Math.abs(pane.scrollTop) / 20 - start;
  return rows.slice(from, from + SHOWN);
};
const prices = (from: number, by: number) =>
  Array.from({ length: SHOWN }, (_, k) => String(from + by * k));
const focused = () => (document.activeElement as HTMLElement).dataset.level;
const key = (name: string) => {
  fireEvent.keyDown(document.activeElement as HTMLElement, { key: name });
};

describe('the place of a scrolled side', () => {
  it('is held by price: the rows stay as levels come and go nearer the best', () => {
    const b = book();
    show(b);
    rest('bids', 100);
    rest('asks', 100);
    expect(inView('bids')).toEqual(prices(2899, -1));
    expect(inView('asks')).toEqual(prices(3101, 1));
    for (const p of [3000, 2998, 2997, 2950]) b.delta('bid', p, p === 3000 ? 50 : 0);
    expect(scroller('bids').scrollTop).toBe(20 * 98);
    expect(inView('bids')).toEqual(prices(2899, -1));
    for (let p = 3001; p <= 3030; p++) b.delta('ask', p, 0);
    // The asks scroll up from their foot: below zero.
    expect(scroller('asks').scrollTop).toBe(-20 * 70);
    expect(inView('asks')).toEqual(prices(3101, 1));
  });

  it('leaves the other rows where they are when its own level goes, and when it is back', () => {
    const b = book();
    show(b);
    rest('bids', 100);
    b.delta('bid', 2899, 0);
    expect(inView('bids')).toEqual(['2900', '2898', '2897', '2896', '2895']);
    b.delta('bid', 2950, 0);
    expect(inView('bids')).toEqual(['2900', '2898', '2897', '2896', '2895']);
    b.delta('bid', 2899, 70);
    expect(inView('bids')).toEqual(prices(2899, -1));
  });

  it('follows the best price at the best level', () => {
    const b = book();
    show(b);
    b.delta('bid', 3000, 50);
    expect(scroller('bids').scrollTop).toBe(0);
    expect(inView('bids')).toEqual(prices(3000, -1));
    // Scrolled and reached by the market: it follows the best again.
    rest('asks', 2);
    for (const p of [3001, 3002, 3003]) b.delta('ask', p, 0);
    expect(scroller('asks').scrollTop).toBe(-0);
    b.delta('ask', 3001, 50);
    expect(inView('asks')[0]).toBe('3001');
    expect(screen.queryByRole('button', { name: 'Best ask' })).toBeNull();
  });

  it('comes back to its level after a book too short for it', () => {
    const b = book(20);
    show(b);
    rest('bids', 12);
    expect(inView('bids')).toEqual(prices(2987, -1));
    for (let p = 2980; p < 2986; p++) b.delta('bid', p, 0);
    expect(inView('bids')).toEqual(prices(2990, -1));
    // The browser tells of the write, or of its own stop: neither is the user's.
    fireEvent.scroll(scroller('bids'));
    for (let p = 2980; p < 2986; p++) b.delta('bid', p, 100);
    expect(inView('bids')).toEqual(prices(2987, -1));
  });

  it('is held by the grouped price', () => {
    const b = book();
    show(b, { group: 5n });
    rest('bids', 10);
    expect(inView('bids')).toEqual(prices(2945, -5));
    for (let p = 2999; p >= 2990; p--) b.delta('bid', p, 0);
    expect(scroller('bids').scrollTop).toBe(20 * 8);
    expect(inView('bids')).toEqual(prices(2945, -5));
  });

  it('is not written while the user scrolls, and is where the scroll comes to rest', () => {
    const b = book();
    show(b);
    scroll('bids', 100);
    b.delta('bid', 3000, 50);
    expect(scroller('bids').scrollTop).toBe(2000);
    fireEvent(scroller('bids'), new Event('scrollend'));
    expect(inView('bids')).toEqual(prices(2900, -1));
    b.delta('bid', 3000, 0);
    expect(inView('bids')).toEqual(prices(2900, -1));
    // A finger that holds the side still is a scroll too, however long.
    let t = 0;
    cleanup();
    show(b, { now: () => t });
    fireEvent.touchStart(scroller('bids'));
    scroll('bids', 100);
    t = 5_000;
    b.delta('bid', 3000, 50);
    expect(scroller('bids').scrollTop).toBe(2000);
    fireEvent.touchEnd(scroller('bids'));
    b.delta('bid', 3000, 0);
    expect(scroller('bids').scrollTop).toBe(20 * 99);
  });

  it('is not written as a wheel, a key or a finger begins to scroll', () => {
    const b = book();
    let t = 0;
    show(b, { now: () => t, onPick: undefined });
    const at = scroller('bids');
    const begins = [
      () => fireEvent.wheel(at),
      () => fireEvent.keyDown(at, { key: 'PageDown' }),
      () => fireEvent.touchMove(at),
    ];
    for (const begin of begins) {
      scroll('bids', 100);
      fireEvent(at, new Event('scrollend'));
      begin();
      // The end of a write of its own, late.
      fireEvent(at, new Event('scrollend'));
      b.delta('bid', 3000, 50);
      expect(at.scrollTop).toBe(2000);
      t += SCROLL_REST_MS;
      b.delta('bid', 3000, 0);
      expect(at.scrollTop).toBe(20 * 99);
      t += SCROLL_REST_MS;
    }
  });

  it('takes a scroll whose event is still to come, and does not undo it', () => {
    const b = book();
    show(b);
    rest('bids', 100);
    scroller('bids').scrollTop = 20 * 150;
    b.delta('bid', 3000, 50);
    expect(scroller('bids').scrollTop).toBe(20 * 150);
    expect(inView('bids')).toHaveLength(SHOWN);
  });

  it('writes the scroll once a move, and not at all while no level changes rank', () => {
    const b = book();
    show(b);
    rest('bids', 100);
    const pane = scroller('bids');
    let top = pane.scrollTop;
    let writes = 0;
    Object.defineProperty(pane, 'scrollTop', {
      configurable: true,
      get: () => top,
      set: (to: number) => {
        writes += 1;
        top = to;
      },
    });
    b.delta('bid', 2899, 70);
    b.delta('bid', 2800, 0);
    expect(writes).toBe(0);
    b.delta('bid', 3000, 50);
    fireEvent.scroll(pane);
    fireEvent(pane, new Event('scrollend'));
    b.delta('bid', 2999, 70);
    expect(writes).toBe(1);
  });
});

describe('the level with the keyboard focus', () => {
  const focus = (name: RegExp) => {
    act(() => {
      screen.getByRole('button', { name }).focus();
    });
  };

  it('stays in view as the best price moves away from it', () => {
    const b = book();
    show(b);
    focus(/^bid 1,499\.50:/);
    for (let p = 3000; p < 3000 + SHOWN - 1; p++) b.delta('bid', p, 50);
    expect(scroller('bids').scrollTop).toBe(0);
    for (let p = 3000 + SHOWN - 1; p < 3020; p++) b.delta('bid', p, 50);
    expect(focused()).toBe('bid 2999');
    expect(inView('bids')).toContain('2999');
    // Levels that come between the first one shown and it.
    for (const p of [3001, 3002, 3003]) b.delta('bid', p, 0);
    for (const p of [3001, 3002, 3003]) b.delta('bid', p, 50);
    expect(inView('bids')).toContain('2999');
    for (let p = 2999; p > 2990; p--) b.delta('bid', p, 0);
    expect(inView('bids')).toContain(focused()?.split(' ')[1]);
  });

  it('stays in view right after Home and End, and after the arrows', () => {
    const b = book();
    show(b);
    focus(/^bid 1,499\.50:/);
    key('End');
    expect(scroller('bids').scrollTop).toBe(20 * (DEEP - SHOWN));
    for (let p = 2753; p < 2760; p++) b.delta('bid', p, 0);
    b.delta('bid', 3000, 50);
    expect(focused()).toBe('bid 2750');
    expect(inView('bids')).toContain('2750');
    b.delta('bid', 2750, 0);
    expect(inView('bids')).toContain(focused()?.split(' ')[1]);
    key('Home');
    b.delta('ask', 3000, 50);
    expect(focused()).toBe('ask 3250');
    expect(inView('asks')).toContain('3250');
    for (let k = 0; k < 30; k++) {
      key('ArrowDown');
      expect(inView('asks')).toContain(focused()?.split(' ')[1]);
    }
    expect(focused()).toBe('ask 3220');
  });

  it('stays at the end of a book that gets shorter and longer as its row goes', () => {
    const px = (text: string) => (text === '' ? 0 : (JSON.parse(text.slice(0, -2)) as number));
    const b = book(60);
    show(b);
    focus(/^bid 1,499\.50:/);
    const pane = scroller('bids');
    const room = pane.firstElementChild as HTMLElement;
    let top = 0;
    /** The browser's stop: at the height the side has at that moment. */
    const stop = (to: number) => {
      const { height, paddingTop, paddingBottom } = room.style;
      const rows = 20 * room.querySelectorAll('tbody tr').length;
      const all = height === '' ? px(paddingTop) + rows + px(paddingBottom) : px(height);
      top = Math.max(0, Math.min(to, all - 20 * SHOWN));
    };
    Object.defineProperty(pane, 'scrollTop', {
      configurable: true,
      get: () => top,
      set: stop,
    });
    key('End');
    expect(top).toBe(20 * (60 - SHOWN));
    // It lays the side out as a row goes, with the others still to come.
    const remove = Reflect.get(Node.prototype, 'removeChild') as (n: Node) => Node;
    vi.spyOn(Node.prototype, 'removeChild').mockImplementation(function <T extends Node>(
      this: Node,
      child: T,
    ) {
      remove.call(this, child);
      if (room.contains(this)) stop(top);
      return child;
    });
    const requote = (from: number, deep: number) => {
      const old = Array.from({ length: 80 }, (_, k) => 2930 + k).filter((p) => p < 3000);
      b.deltas(
        old.map((p) => ({ side: 'bid', price: p, qty: p <= from && p > from - deep ? 50 : 0 })),
      );
      fireEvent.scroll(pane);
      fireEvent(pane, new Event('scrollend'));
    };
    for (const [from, deep] of [
      [2997, 51],
      [2999, 61],
      [2995, 54],
      [2998, 51],
      [2999, 60],
    ] as const) {
      requote(from, deep);
      expect(inView('bids')).toContain(focused()?.split(' ')[1]);
      // Never more than what the book grew by from its end.
      expect(top).toBeGreaterThanOrEqual(20 * (51 - SHOWN));
    }
  });

  it('goes back to its level once it is there again, and does not wander', () => {
    const b = book(20);
    show(b);
    focus(/^bid 1,499\.50:/);
    key('End');
    expect(focused()).toBe('bid 2980');
    for (let k = 0; k < 3; k++) {
      for (let p = 2980; p < 2986; p++) b.delta('bid', p, 0);
      expect(focused()).toBe('bid 2986');
      expect(inView('bids')).toContain('2986');
      for (let p = 2985; p >= 2980; p--) b.delta('bid', p, 100);
      expect(focused()).toBe('bid 2980');
      expect(inView('bids')).toEqual(prices(2984, -1));
    }
    // The next key goes on from the level it is on.
    b.delta('bid', 2980, 0);
    key('ArrowUp');
    expect(focused()).toBe('bid 2982');
    b.delta('bid', 2980, 100);
    expect(focused()).toBe('bid 2982');
  });

  it('is not taken from the buttons of the ladder', () => {
    const b = book();
    show(b);
    focus(/^bid 1,499\.50:/);
    rest('bids', 100);
    const back = screen.getByRole('button', { name: 'Best bid' });
    act(() => {
      back.focus();
    });
    b.delta('bid', 3000, 50);
    expect(document.activeElement).toBe(back);
  });

  it('does not pull the side back when the user scrolls away from it', () => {
    const b = book();
    show(b);
    focus(/^bid 1,499\.50:/);
    rest('bids', 100);
    b.delta('bid', 3000, 50);
    expect(inView('bids')).toEqual(prices(2899, -1));
  });

  it('scrolls nothing as the focus passes to another level, and shows one the keys go to', () => {
    const into = vi.fn();
    Element.prototype.scrollIntoView = into;
    // Every level is out of the window, so cut off.
    vi.spyOn(HTMLButtonElement.prototype, 'getBoundingClientRect').mockReturnValue(
      new DOMRect(0, -40, 50, 16),
    );
    const stop = installReveal(document);
    try {
      show(book());
      focus(/^bid 1,499\.50:/);
      into.mockClear();
      for (const to of [40, 80, 120]) scroll('bids', to);
      expect(focused()).not.toBe('bid 2999');
      expect(focused()).toMatch(/^bid /);
      expect(into).not.toHaveBeenCalled();
      key('ArrowDown');
      expect(into).toHaveBeenCalledTimes(1);
      // And one that Tab comes to.
      focus(/^ask 1,500\.50:/);
      expect(into).toHaveBeenCalledTimes(2);
    } finally {
      stop();
      Reflect.deleteProperty(Element.prototype, 'scrollIntoView');
    }
  });

  it('does not hold the side for a level a pointer picked', () => {
    const b = book();
    show(b);
    const level = screen.getByRole('button', { name: /^bid 1,499\.50:/ });
    fireEvent.pointerDown(level);
    focus(/^bid 1,499\.50:/);
    for (let p = 3000; p < 3020; p++) b.delta('bid', p, 50);
    expect(scroller('bids').scrollTop).toBe(0);
    expect(inView('bids')[0]).toBe('3019');
  });

  it.each([
    ['bids', 'bid', 1],
    ['asks', 'ask', -1],
  ] as const)('stays at the best of the %s with its button, by keyboard', (pane, side, by) => {
    const b = book();
    show(b);
    rest(pane, 100);
    const name = `Best ${side}`;
    const back = screen.getByRole('button', { name });
    act(() => {
      back.focus();
    });
    const first = side === 'bid' ? 2999 : 3001;
    const moved = vi.fn();
    document.addEventListener('focusin', moved);
    fireEvent.click(back);
    expect(inView(pane)).toEqual(prices(first, -by));
    // Better prices come, and go: at the best each time, the focus where it was.
    const other = side === 'bid' ? 'ask' : 'bid';
    for (let k = 1; k < 30; k++) {
      b.delta(other, first + by * (k + 1), 0);
      b.delta(side, first + by * k, 50);
      expect(scroller(pane).scrollTop).toBe(side === 'bid' ? 0 : -0);
      expect(inView(pane)[0]).toBe(String(first + by * k));
      expect(document.activeElement).toBe(back);
    }
    b.delta(side, first + by * 29, 0);
    expect(document.activeElement).toBe(back);
    expect(moved).not.toHaveBeenCalled();
    document.removeEventListener('focusin', moved);
    // One Tab stop among the levels: the best there is.
    const stops = [...document.querySelectorAll<HTMLElement>('button[data-level]')];
    expect(stops.filter((e) => e.tabIndex === 0).map((e) => e.dataset.level)).toEqual([
      `${side} ${String(first + by * 28)}`,
    ]);
    // An arrow goes to the best of that moment, and the button goes.
    key(side === 'bid' ? 'ArrowDown' : 'ArrowUp');
    expect(focused()).toBe(`${side} ${String(first + by * 28)}`);
    expect(screen.queryByRole('button', { name })).toBeNull();
  });

  it('leaves the best for the ends and for the scroll of the user', () => {
    const b = book();
    show(b);
    const toBest = () => {
      rest('bids', 100);
      const back = screen.getByRole('button', { name: 'Best bid' });
      // Without the focus, as a screen reader may press it.
      fireEvent.click(back);
      expect(document.activeElement).toBe(back);
      expect(scroller('bids').scrollTop).toBe(0);
      return back;
    };
    toBest();
    key('End');
    expect(focused()).toBe('bid 2750');
    expect(inView('bids')).toContain('2750');
    toBest();
    key('Home');
    expect(focused()).toBe('ask 3250');
    const back = toBest();
    rest('bids', 50);
    b.delta('bid', 3000, 50);
    expect(inView('bids')).toEqual(prices(2949, -1));
    expect(document.activeElement).toBe(back);
  });

  it('drops the button once the focus leaves it, at the best level', () => {
    show(book(), { onBars: () => undefined });
    rest('bids', 100);
    const back = screen.getByRole('button', { name: 'Best bid' });
    act(() => {
      back.focus();
    });
    fireEvent.click(back);
    expect(screen.queryByRole('button', { name: 'Best bid' })).toBe(back);
    act(() => {
      screen.getByRole('button', { name: /^Size/ }).focus();
    });
    expect(screen.queryByRole('button', { name: 'Best bid' })).toBeNull();
  });

  it('goes to the best level with its button, by pointer', () => {
    show(book());
    rest('bids', 100);
    const back = screen.getByRole('button', { name: 'Best bid' });
    fireEvent.pointerDown(back);
    act(() => {
      back.focus();
    });
    fireEvent.click(back);
    expect(focused()).toBe('bid 2999');
    expect(screen.queryByRole('button', { name: 'Best bid' })).toBeNull();
  });

  it('picks once with a key held down', () => {
    show(book());
    focus(/^bid 1,499\.50:/);
    const at = document.activeElement as HTMLElement;
    // False: the browser makes no click of it.
    expect(fireEvent.keyDown(at, { key: 'Enter' })).toBe(true);
    expect(fireEvent.keyDown(at, { key: 'Enter', repeat: true })).toBe(false);
  });

  it('picks nothing with Space if its level went before it was let go', () => {
    const b = book();
    show(b);
    focus(/^bid 1,499\.50:/);
    const press = () => fireEvent.keyDown(document.activeElement as HTMLElement, { key: ' ' });
    const letGo = () => fireEvent.keyUp(document.activeElement as HTMLElement, { key: ' ' });
    press();
    expect(letGo()).toBe(true);
    press();
    b.delta('bid', 2999, 0);
    expect(focused()).toBe('bid 2998');
    expect(letGo()).toBe(false);
    // The next press is its own.
    press();
    expect(letGo()).toBe(true);
  });
});

describe('a press on a level', () => {
  const onPick = vi.fn();
  beforeEach(() => {
    vi.useFakeTimers();
    onPick.mockClear();
    vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (
      this: HTMLElement,
    ) {
      // The rows keep the height they are taken to have with no layout.
      return this.tagName === 'TR' ? new DOMRect() : new DOMRect(0, 0, 300, 400);
    });
  });
  afterEach(() => {
    vi.useRealTimers();
  });
  const at = (clientX = 20, clientY = 200, more: object = {}) => ({
    pointerId: 1,
    isPrimary: true,
    button: 0,
    pointerType: 'mouse',
    clientX,
    clientY,
    ...more,
  });
  const best = () => screen.getByRole('button', { name: /^bid 1,499\.50:/ });
  const wait = (ms: number) => {
    act(() => {
      vi.advanceTimersByTime(ms);
    });
  };
  /** Released over whatever is there now: the browser sends its click there. */
  const release = (on: Element, more: object = {}) => {
    fireEvent.pointerUp(on, at(20, 200, more));
    fireEvent.click(on, { detail: 1 });
  };

  it('takes the price there was, though the row is another by the release', () => {
    const b = book();
    show(b, { onPick });
    fireEvent.pointerDown(best(), at());
    b.delta('bid', 2999, 0);
    b.delta('bid', 3000, 50);
    expect(onPick).not.toHaveBeenCalled();
    release(screen.getByRole('button', { name: /^bid 1,500\.00:/ }));
    wait(1_000);
    expect(onPick.mock.calls).toEqual([[2999n]]);
  });

  it('takes it with no click from the browser, by mouse at once and by finger a little later', () => {
    const b = book();
    show(b, { onPick });
    fireEvent.pointerDown(best(), at());
    b.delta('bid', 2999, 0);
    fireEvent.pointerUp(scroller('bids'), at());
    wait(0);
    expect(onPick.mock.calls).toEqual([[2999n]]);
    b.delta('bid', 2999, 100);
    const finger = { pointerType: 'touch' };
    const level = best();
    fireEvent.pointerDown(level, at(20, 200, finger));
    b.delta('bid', 2999, 0);
    // A level that left the book tells only itself of the release.
    fireEvent.pointerUp(level, at(20, 200, finger));
    wait(CLICK_WAIT_MS - 1);
    expect(onPick).toHaveBeenCalledTimes(1);
    wait(1);
    expect(onPick).toHaveBeenCalledTimes(2);
  });

  it('takes it once where the row stayed, and from the keyboard and a screen reader', () => {
    show(book(), { onPick });
    fireEvent.pointerDown(best(), at());
    release(best());
    wait(1_000);
    expect(onPick.mock.calls).toEqual([[2999n]]);
    // Enter, Space and most screen readers: a click with no pointer.
    fireEvent.click(best(), { detail: 0 });
    expect(onPick).toHaveBeenCalledTimes(2);
  });

  it('takes a click that no press of a pointer came before', () => {
    show(book(), { onPick });
    fireEvent.click(best(), { detail: 1 });
    expect(onPick).toHaveBeenCalledTimes(1);
  });

  it('takes nothing where the pointer moved, scrolled, was taken away or is not the main button', () => {
    const b = book();
    show(b, { onPick });
    const not: (() => void)[] = [
      () => {
        // Dragged to another row.
        const other = screen.getByRole('button', { name: /^bid 1,498\.50:/ });
        fireEvent.pointerUp(other, at(20, 245));
        fireEvent.click(other, { detail: 1 });
      },
      () => {
        fireEvent.pointerUp(document.body, at(-5, 200));
      },
      () => {
        fireEvent.pointerCancel(best(), at());
        fireEvent.pointerUp(best(), at());
      },
      () => {
        fireEvent.wheel(best());
        release(best());
      },
      () => {
        // Slid, and scrolled meanwhile.
        fireEvent.wheel(best());
        fireEvent.pointerUp(best(), at(40, 200));
        fireEvent.click(best(), { detail: 1 });
      },
      () => {
        scroll('bids', 1);
        fireEvent.pointerUp(best(), at());
      },
    ];
    for (const end of not) {
      fireEvent.pointerDown(best(), at(end === not[1] ? 2 : 20));
      end();
      wait(1_000);
    }
    fireEvent.pointerDown(best(), at(20, 200, { button: 2 }));
    fireEvent.pointerUp(best(), at(20, 200, { button: 2 }));
    wait(1_000);
    expect(onPick).not.toHaveBeenCalled();
  });

  it.each(['mouse', 'touch'])('takes one that slid along its button, by %s', (pointerType) => {
    const b = book();
    show(b, { onPick });
    const slide = (by: number, meanwhile: () => void) => {
      const level = best();
      fireEvent.pointerDown(level, at(20, 200, { pointerType }));
      meanwhile();
      const on = document.querySelector('button[data-level^="bid"]') as HTMLElement;
      fireEvent.pointerUp(on, at(20 + by, 200, { pointerType }));
      fireEvent.click(on, { detail: 1 });
      wait(1_000);
    };
    for (const by of [11, 14, 30]) slide(by, () => undefined);
    expect(onPick.mock.calls).toEqual([[2999n], [2999n], [2999n]]);
    onPick.mockClear();
    // The row is another by then: not the price pressed, and not taken.
    slide(14, () => {
      b.delta('bid', 3000, 50);
    });
    expect(onPick).not.toHaveBeenCalled();
  });

  it('takes nothing in another view than the one it began in', () => {
    const b = book();
    const view = (group: bigint) => (
      <Ladder store={b.store} id={42} fit onPick={onPick} group={group} />
    );
    const { rerender } = render(view(1n));
    fireEvent.pointerDown(best(), at());
    rerender(view(5n));
    fireEvent.pointerUp(scroller('bids'), at());
    rerender(view(1n));
    // Away and back: its level is there again.
    fireEvent.pointerDown(best(), at());
    rerender(view(5n));
    rerender(view(1n));
    fireEvent.pointerUp(best(), at(40, 200));
    fireEvent.click(best(), { detail: 1 });
    fireEvent.pointerDown(best(), at(20, 200, { pointerType: 'touch' }));
    fireEvent.pointerUp(best(), at(20, 200, { pointerType: 'touch' }));
    rerender(view(5n));
    wait(1_000);
    expect(onPick).not.toHaveBeenCalled();
  });

  it('ends the touch of a level that left the book, so the side is held again', () => {
    const b = book();
    let t = 0;
    show(b, { now: () => t });
    const level = best();
    fireEvent.touchStart(level);
    rest('bids', 100);
    expect(level.isConnected).toBe(false);
    fireEvent.touchEnd(level);
    scroll('bids', 120);
    t = 5_000;
    b.delta('bid', 3000, 50);
    expect(scroller('bids').scrollTop).toBe(20 * 121);
  });
});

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
    fireEvent.pointerDown(screen.getByRole('button', { name: 'Best bid' }));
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
    expect(print).toMatch(/\.sideRows \{\s*padding: 0 !important;\s*height: auto !important;/);
    expect(print).toMatch(/\.sideScroll \{\s*max-height: none !important;/);
  });
});
