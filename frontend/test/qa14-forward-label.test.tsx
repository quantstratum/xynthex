// @vitest-environment jsdom
// QA r14 on v1.0.7: the chain's forward label covers no cell's text (71),
// the folded indicator chips stand under the chart rather than over its
// volume bars, and the legend toggle's chevron turns when it is open.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import type { MarketStore } from '../src/store/market';
import { publishedFromWire } from '../src/units';
import {
  CandleChart,
  FOLDED_STRIP_PX,
  foldPanes,
  foldWithStrip,
} from '../src/ui/chart/CandleChart';
import { CompactChain, forwardLabel, OptionsChain } from '../src/ui/OptionsChain';
import { definition, FakeNet, FakeTimers, released } from './fake';

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});
beforeEach(() => {
  localStorage.clear();
});

const css = (f: string) => readFileSync(join(__dirname, '../src/ui', f), 'utf8');
const rule = (s: string, selector: string) =>
  new RegExp(`(?:^|\\n)${selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')} \\{([^}]*)\\}`).exec(
    s,
  )?.[1] ?? '';

// 2027-01-05, 00:00 UTC.
const JAN05 = '1799107200000000000';

describe('71: the forward label covers no cell text', () => {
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
  const STRIKES = Array.from({ length: 13 }, (_, n) => 920 + 10 * n);

  /** The QA's chain: strikes 920 to 1,040, forward 977.16, index 977.08. */
  function setup() {
    let feed = 1;
    const rel = () => released((feed += 1));
    const net = new FakeNet();
    const options = { url: 'u', token: 't', socket: net.factory, timers: new FakeTimers() };
    const market = new MarketClient(options);
    const orders = new OrdersClient(options);
    market.start();
    const ms = net.last();
    ms.open();
    ms.emit(welcome);
    market.watch('all');
    const sub = (ms.sent as { type: string; id: number }[]).find((m) => m.type === 'subscribe');
    ms.emit({ type: 'definitionsEnd', id: sub?.id ?? 0, defSeq: '0' });
    market.watch('reference');
    STRIKES.forEach((k, n) => {
      for (const [id, pc] of [
        [100 + 2 * n, 'Call'],
        [101 + 2 * n, 'Put'],
      ] as const)
        ms.emit(
          definition(id, `XYZ-20270105-${String(k)}-${pc[0]}`, 'Option', id, {
            expiry: JAN05,
            strike: String(k),
            putCall: pc,
          }),
        );
    });
    ms.emit({
      type: 'refSnapshot',
      ...rel(),
      refSeq: '1',
      index: { eventT: '1', value: '977.08', stale: false },
      forwards: [{ expiry: JAN05, eventT: '1', value: '977.16' }],
      fixings: [],
    });
    return { market, orders };
  }

  it('the label says "F" and the forward; the index and the strikes are in the tooltip and its name', () => {
    const p = publishedFromWire;
    expect(forwardLabel(p('977.16'), p('970'), { index: p('977.08'), next: p('980') })).toEqual({
      text: 'F 977.16',
      aria: 'forward 977.16, index 977.08, between strikes 970 and 980',
      title: 'Forward 977.16 · index 977.08: the line between strikes 970 and 980',
    });
    // Past the last strike shown, and with no index.
    expect(forwardLabel(p('1004.5'), p('1000'), { index: null, next: null })).toEqual({
      text: 'F 1,004.50',
      aria: 'forward 1,004.50, above strike 1,000',
      title: 'Forward 1,004.50: the line above strike 1,000',
    });
  });

  for (const [name, view] of [
    [
      'the Chain view',
      (c: ReturnType<typeof setup>) => (
        <OptionsChain
          market={c.market}
          orders={c.orders}
          selected={null}
          onSelect={() => {}}
          onTrade={() => {}}
          ticket={null}
          picked={null}
          onPick={() => {}}
        />
      ),
    ],
    [
      'the chain strip on Trade',
      (c: ReturnType<typeof setup>) => (
        <CompactChain
          market={c.market}
          orders={c.orders}
          expiry={BigInt(JAN05)}
          selected={null}
          onSelect={() => {}}
          onTrade={() => {}}
        />
      ),
    ],
  ] as const) {
    it(`${name}: only "F 977.16" at the end of the line; the rest in its tooltip`, () => {
      render(view(setup()));
      const note = screen.getByRole('note', { name: /^forward / });
      // What shows: the hidden detail (QA 75) is the cell's description.
      const shown = note.querySelector('[aria-hidden="true"]:not([id])');
      expect(shown?.textContent).toBe('F 977.16');
      expect(shown?.textContent).not.toMatch(/index/);
      expect(note.getAttribute('aria-label')).toBe(
        'forward 977.16, index 977.08, between strikes 970 and 980',
      );
      // On the row over the line, after its last cell, not in the strike's,
      // whose tooltip has it all.
      const td = note.closest('tr')?.querySelector<HTMLElement>('td[data-sticky="both"]') ?? null;
      expect(td).not.toBeNull();
      expect(td?.contains(note)).toBe(false);
      expect(note.closest('td')?.nextElementSibling).toBeNull();
      expect(td?.closest('tr')?.dataset['forwardBelow']).toBe('true');
      expect(td?.getAttribute('title')).toBe(
        'Forward 977.16 · index 977.08: the line between strikes 970 and 980',
      );
      // No other strike cell has a tooltip.
      const titled = [...document.querySelectorAll('td[data-sticky="both"][title]')];
      expect(titled).toEqual([td]);
    });
  }

  it('the label is 16 px at the right end of the line, on the panel colour', () => {
    const s = css('OptionsChain.module.css');
    const tag = rule(s, '.forwardTag');
    // An overlay: no height (68 still holds); it takes the pointer for its
    // own tooltip (QA 74).
    expect(tag).toMatch(/position: absolute;/);
    expect(tag).not.toMatch(/pointer-events: none;/);
    expect(tag).toMatch(/height: 16px;/);
    expect(tag).toMatch(/font: 500 11px\/16px var\(--font-num\);/);
    expect(tag).toMatch(/background: var\(--bg-panel\);/);
    expect(tag).toMatch(/box-sizing: border-box;/);
    expect(tag).toMatch(/transform: translateY\(calc\(50% \+ 0\.5px\)\);/);
    expect(tag).toMatch(/right: 0;/);
    // Its cell takes no width and stays in view as the table scrolls.
    const cell = rule(s, '.table tr > td.forwardCell');
    expect(cell).toMatch(/position: sticky;\s*right: 0;/);
    expect(cell).toMatch(/width: 0;/);
    // No ring that would reach past the chip.
    expect(tag).not.toMatch(/box-shadow/);
    // The ATM pill inside the strikes' text: 12 px of line and its 1 px
    // border, no vertical padding (it was 22 px and met the chip; at 16 px
    // its border still met it, QA 74).
    const pill = rule(s, '.atmPill');
    expect(pill).toMatch(/padding: 0 8px;/);
    expect(pill).toMatch(/line-height: 12px;/);
    expect(pill).toMatch(/border: 1px solid var\(--option-atm\);/);
  });
});

describe('r14: the folded indicator chips stand under the chart', () => {
  it('the canvas gives the strip its height, and the panes fold again in what is left', () => {
    expect(FOLDED_STRIP_PX).toBe(26);
    // Nothing folded: no strip, the canvas has it all.
    expect(foldWithStrip(588, ['rsi', 'macd'], null)).toEqual({
      fold: { paned: ['rsi', 'macd'], folded: [], forced: null },
      canvas: 588,
    });
    // Not laid out: nothing folds.
    expect(foldWithStrip(0, ['rsi', 'macd'], null).canvas).toBe(0);
    // Room for one pane in 340 px, none in the 314 px the strip leaves.
    expect(foldPanes(340, ['rsi', 'macd'], null).folded).toEqual(['macd']);
    expect(foldWithStrip(340, ['rsi', 'macd'], null)).toEqual({
      fold: { paned: [], folded: ['rsi', 'macd'], forced: null },
      canvas: 314,
    });
    // RSI expanded past the room: it shows, MACD stays a chip, the strip stays.
    expect(foldWithStrip(320, ['rsi', 'macd'], 'rsi')).toEqual({
      fold: { paned: ['rsi'], folded: ['macd'], forced: 'rsi' },
      canvas: 294,
    });
    // Every height: a strip that came never goes away for its own height.
    for (let h = 1; h <= 700; h += 1) {
      const all = foldPanes(h, ['rsi', 'macd'], 'macd');
      const { fold } = foldWithStrip(h, ['rsi', 'macd'], 'macd');
      if (all.folded.length > 0 || all.forced !== null)
        expect(fold.folded.length > 0 || fold.forced !== null).toBe(true);
    }
  });

  /** A ResizeObserver that reports once, as a browser does when it starts observing. */
  class ReportOnce {
    constructor(private readonly cb: ResizeObserverCallback) {}
    observe() {
      this.cb([], this);
    }
    unobserve() {}
    disconnect() {}
  }

  function chart(height: number) {
    vi.stubGlobal('ResizeObserver', ReportOnce);
    vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(height);
    vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(900);
    vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(null);
    const option = {
      id: 42,
      symbol: 'XYZ-20270105-1000-C',
      kind: 'Option',
      tick: publishedFromWire('0.01'),
      lot: publishedFromWire('0.01'),
      contractSize: publishedFromWire('1'),
      minQty: 1n,
      maxQty: 100n,
      expiry: BigInt(JAN05),
      strike: publishedFromWire('1000'),
      putCall: 'Call',
      status: 'Active',
    };
    const store = {
      instrument: (id: number) => (id === 42 ? option : undefined),
      candleSeries: () => undefined,
      candles: () => [],
      wantCandleHistory: () => undefined,
      loadCandleHistory: () => Promise.resolve(),
      mark: () => null,
      subscribe: () => () => undefined,
      version: () => 0,
    } as unknown as MarketStore;
    const orders = new OrdersClient({
      url: 'u',
      token: 't',
      socket: new FakeNet().factory,
      timers: new FakeTimers(),
    });
    return render(<CandleChart store={store} orders={orders} id={42} />);
  }

  it('the chips are a strip after the chart body, not an overlay on the price pane', () => {
    chart(320);
    const group = screen.getByRole('group', { name: 'folded indicator panes' });
    fireEvent.click(within(group).getByRole('button', { name: 'show the RSI 14 pane' }));
    within(group).getByRole('button', { name: 'fold the RSI 14 pane' });
    within(group).getByRole('button', { name: 'show the MACD 12 26 9 pane' });
    // Not placed over the canvas: no position of its own, and outside the
    // box that holds the canvas and the legend.
    expect(group.getAttribute('style')).toBeNull();
    const readout = screen.getByRole('group', { name: 'chart readout' });
    const canvasWrap = readout.parentElement;
    expect(canvasWrap?.contains(group)).toBe(false);
    // The strip comes after the chart body, in the box measured for the panes.
    const body = canvasWrap?.parentElement?.parentElement;
    expect(body?.nextElementSibling).toBe(group);
    expect(group.parentElement).toBe(body?.parentElement);
    const s = css('chart/CandleChart.module.css');
    const strip = rule(s, '.foldedPanes');
    expect(strip).not.toMatch(/position: absolute/);
    expect(strip).toMatch(/flex: none;/);
    expect(strip).toMatch(/height: 26px;/);
    expect(strip).toMatch(/box-sizing: border-box;/);
    expect(rule(s, '.stage')).toMatch(/flex-direction: column;/);
  });

  it('a tall chart has no strip', () => {
    chart(588);
    expect(screen.queryByRole('group', { name: 'folded indicator panes' })).toBeNull();
  });
});

describe("r14: the legend toggle's chevron turns when the legend is open", () => {
  it('rotates the masked span Icon renders (there is no svg)', () => {
    const s = css('chart/CandleChart.module.css');
    expect(s).not.toMatch(/\.legendToggle\[aria-expanded='true'\] svg/);
    expect(rule(s, ".legendToggle[aria-expanded='true'] > span")).toMatch(
      /transform: rotate\(180deg\);/,
    );
  });
});
