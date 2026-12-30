// @vitest-environment jsdom
// QA 68 to 70 (v1.0.6): the chain's forward line takes no height, the
// chart folds the indicator panes it has no room for, and the instrument
// search matches tokens.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import type { Instrument, MarketStore } from '../src/store/market';
import { publishedFromWire } from '../src/units';
import {
  CandleChart,
  foldPanes,
  MAIN_PANE_MIN_PX,
  OSCILLATOR_MIN_PX,
  paneHeights,
  tightLegend,
} from '../src/ui/chart/CandleChart';
import { Navigator } from '../src/ui/Navigator';
import { instrumentWords, matchRank, navigatorRows, searchTokens } from '../src/ui/navigatorRows';
import { CompactChain, OptionsChain } from '../src/ui/OptionsChain';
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

// 2027-03-26 and 2027-01-05, 00:00 UTC.
const MAR26 = '1806019200000000000';
const JAN05 = '1799107200000000000';

describe('68: the forward line is an overlay, no row moves when the forward crosses a strike', () => {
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
  const STRIKES = Array.from({ length: 30 }, (_, n) => 700 + 25 * n);
  let feed = 1;
  const rel = () => released((feed += 1));

  function setup(forward: string) {
    feed = 1;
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
          definition(id, `XYZ-20270326-${String(k)}-${pc[0]}`, 'Option', id, {
            expiry: MAR26,
            strike: String(k),
            putCall: pc,
          }),
        );
    });
    ms.emit({
      type: 'refSnapshot',
      ...rel(),
      refSeq: '1',
      index: { eventT: '1', value: forward, stale: false },
      forwards: [{ expiry: MAR26, eventT: '1', value: forward }],
      fixings: [],
    });
    const moveForward = (value: string, refSeq: number) => {
      act(() => {
        ms.emit({
          type: 'optionForward',
          ...rel(),
          refSeq: String(refSeq),
          expiry: MAR26,
          eventT: '3',
          value,
        });
      });
    };
    return { market, orders, moveForward };
  }

  /** Each body row's strike (the forward chip aside), and the strike the line is under. */
  const layout = () => {
    const table = [...document.querySelectorAll('table')].find((t) =>
      t.querySelector('caption')?.textContent.startsWith('Calls on the left'),
    );
    const rows = [...(table?.querySelectorAll<HTMLTableRowElement>('tbody tr') ?? [])];
    const strike = (tr: HTMLTableRowElement) => {
      const td = tr.querySelector<HTMLElement>('td[data-sticky="both"]');
      const copy = td?.cloneNode(true) as HTMLElement | undefined;
      copy?.querySelector('[data-testid="forward-line"]')?.remove();
      return copy?.textContent.replace(/ATM/, '').trim() ?? '(no strike cell)';
    };
    return {
      strikes: rows.map(strike),
      lineUnder: rows.filter((tr) => tr.dataset['forwardBelow'] === 'true').map(strike),
    };
  };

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
      'the chain strip under an option on Trade',
      (c: ReturnType<typeof setup>) => (
        <CompactChain
          market={c.market}
          orders={c.orders}
          expiry={BigInt(MAR26)}
          selected={null}
          onSelect={() => {}}
          onTrade={() => {}}
        />
      ),
    ],
  ] as const) {
    it(`${name}: every body row is a strike row; the line moves between them, never a row`, () => {
      const c = setup('1000.26');
      render(view(c));
      const before = layout();
      // Every row is a strike row: the forward is no row of its own.
      expect(before.strikes).toHaveLength(13);
      expect(before.strikes.every((s) => /^[\d,]+$/.test(s))).toBe(true);
      expect(before.lineUnder).toEqual(['1,000']);
      const note = screen.getByRole('note', { name: /^forward / });
      expect(note.getAttribute('aria-label')).toBe(
        'forward 1,000.26, index 1,000.26, between strikes 1,000 and 1,025',
      );
      // Its label: "F" and the forward only, the index in the tooltip (QA 71)
      // and in its hidden detail (QA 75).
      expect(note.querySelector('[aria-hidden="true"]:not([id])')?.textContent).toBe('F 1,000.26');
      // The QA's tick: the forward from 1,000.26 to 999.66 and back crosses
      // the 1,000 strike. The same rows, the line on another edge.
      c.moveForward('999.66', 2);
      const after = layout();
      expect(after.strikes).toEqual(before.strikes);
      expect(after.lineUnder).toEqual(['975']);
      expect(screen.getByRole('note', { name: /^forward / }).getAttribute('aria-label')).toBe(
        'forward 999.66, index 1,000.26, between strikes 975 and 1,000',
      );
      c.moveForward('1000.26', 3);
      expect(layout().lineUnder).toEqual(['1,000']);
      expect(layout().strikes).toEqual(before.strikes);
      expect(screen.getAllByRole('note', { name: /^forward / })).toHaveLength(1);
    });
  }

  it('the line and its chip take no height; the chip takes the pointer for its title (QA 74)', () => {
    const s = css('OptionsChain.module.css');
    expect(s).not.toMatch(/forwardRow/);
    const tag = /\.forwardTag \{([^}]*)\}/.exec(s)?.[1] ?? '';
    // In the header, its height kept with or without a forward; it takes the
    // pointer for its own tooltip (QA 74).
    expect(tag).toMatch(/display: block;\s*height: 14px;/);
    expect(tag).not.toMatch(/pointer-events: none;/);
    // The line is an inset shadow on the row's cells: no border, no height.
    expect(s).toMatch(
      /\.table tr\[data-forward-below='true'\] > td \{\s*box-shadow: inset 0 -1px 0 var\(--option-atm\);\s*\}/,
    );
  });
});

describe('69: the indicator panes fold rather than squash', () => {
  it('each pane needs 60 px under a 240 px price pane; the rest fold', () => {
    expect(OSCILLATOR_MIN_PX).toBe(60);
    expect(MAIN_PANE_MIN_PX).toBe(240);
    // The option chart over the chain strip (QA: 185 px of price, 25 px each).
    expect(foldPanes(263, ['rsi', 'macd'], null)).toEqual({
      paned: [],
      folded: ['rsi', 'macd'],
      forced: null,
    });
    // Room for one: RSI keeps its pane, MACD folds.
    expect(foldPanes(360, ['rsi', 'macd'], null)).toEqual({
      paned: ['rsi'],
      folded: ['macd'],
      forced: null,
    });
    expect(paneHeights(360, 1)).toEqual([240, 92]);
    // The user expands MACD: it takes the one pane there is room for.
    expect(foldPanes(360, ['rsi', 'macd'], 'macd')).toEqual({
      paned: ['macd'],
      folded: ['rsi'],
      forced: null,
    });
    // Room for both (768 x 757): nothing folds, each at least 60 px.
    expect(foldPanes(413, ['rsi', 'macd'], null).folded).toEqual([]);
    expect(paneHeights(413, 2)).toEqual([240, 72.5, 72.5]);
    // Past the room, an expanded pane still shows at 60 px: the price pane gives way.
    expect(foldPanes(263, ['rsi', 'macd'], 'rsi')).toEqual({
      paned: ['rsi'],
      folded: ['macd'],
      forced: 'rsi',
    });
    expect(paneHeights(263, 1)).toEqual([175, 60]);
    // An indicator turned off is neither paned nor folded; not laid out folds nothing.
    expect(foldPanes(263, [], 'rsi')).toEqual({ paned: [], folded: [], forced: null });
    expect(foldPanes(0, ['rsi', 'macd'], null).paned).toEqual(['rsi', 'macd']);
    // The legend reads the panes drawn: none folded leaves the price pane its room.
    expect(tightLegend(900, 263, 0)).toBe(true);
    expect(tightLegend(900, 300, 0)).toBe(false);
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
    const perp = {
      id: 42,
      symbol: 'XYZ-20270326-1000-C',
      kind: 'Option',
      tick: publishedFromWire('0.01'),
      lot: publishedFromWire('0.01'),
      contractSize: publishedFromWire('1'),
      minQty: 1n,
      maxQty: 100n,
      expiry: BigInt(MAR26),
      strike: publishedFromWire('1000'),
      putCall: 'Call',
      status: 'Active',
    };
    const store = {
      instrument: (id: number) => (id === 42 ? perp : undefined),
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

  it('a short chart shows RSI and MACD as chips; one expands, and folds back', () => {
    chart(263);
    const group = screen.getByRole('group', { name: 'folded indicator panes' });
    const rsi = within(group).getByRole('button', { name: 'show the RSI 14 pane' });
    expect(rsi.getAttribute('aria-expanded')).toBe('false');
    within(group).getByRole('button', { name: 'show the MACD 12 26 9 pane' });
    fireEvent.click(rsi);
    const fold = within(group).getByRole('button', { name: 'fold the RSI 14 pane' });
    expect(fold.getAttribute('aria-expanded')).toBe('true');
    expect(within(group).queryByRole('button', { name: 'show the RSI 14 pane' })).toBeNull();
    within(group).getByRole('button', { name: 'show the MACD 12 26 9 pane' });
    fireEvent.click(fold);
    within(group).getByRole('button', { name: 'show the RSI 14 pane' });
  });

  it('a tall chart folds nothing', () => {
    chart(588);
    expect(screen.queryByRole('group', { name: 'folded indicator panes' })).toBeNull();
  });
});

describe('70: the instrument search matches tokens', () => {
  const base = {
    tick: publishedFromWire('0.5'),
    lot: publishedFromWire('0.01'),
    contractSize: publishedFromWire('1'),
    minQty: 1n,
    maxQty: 1000n,
    status: 'Active',
    underlying: 'XYZ',
    quote: 'USDC',
  };
  const inst = (id: number, symbol: string, kind: string, extra: object = {}): Instrument =>
    ({
      ...base,
      id,
      symbol,
      kind,
      expiry: 0n,
      strike: publishedFromWire('0'),
      putCall: 'None',
      ...extra,
    }) as unknown as Instrument;
  const option = (id: number, expiry: string, ymd: string, strike: string, pc: 'Call' | 'Put') =>
    inst(id, `XYZ-${ymd}-${strike}-${pc[0]}`, 'Option', {
      expiry: BigInt(expiry),
      strike: publishedFromWire(strike),
      putCall: pc,
    });
  // Options listed before the future, so the ranking has work to do.
  const LIST: Instrument[] = [
    inst(1, 'XYZ-USDC', 'Spot'),
    inst(3, 'XYZ-PERP', 'Perpetual'),
    option(10, JAN05, '20270105', '1000', 'Call'),
    option(11, JAN05, '20270105', '1000', 'Put'),
    option(12, JAN05, '20270105', '1050', 'Call'),
    option(13, JAN05, '20270105', '10000', 'Call'),
    option(20, MAR26, '20270326', '1000', 'Call'),
    option(21, MAR26, '20270326', '1000', 'Put'),
    option(22, MAR26, '20270326', '1500', 'Put'),
    inst(2, 'XYZ-20270326', 'Future', { expiry: BigInt(MAR26) }),
  ];
  const found = (q: string) =>
    navigatorRows(LIST, q).flatMap((r) => (r.kind === 'instrument' ? [r.instrument.symbol] : []));

  it('splits on spaces and dashes, upper case', () => {
    expect(searchTokens('  1000 c ')).toEqual(['1000', 'C']);
    expect(searchTokens('C-1000')).toEqual(['C', '1000']);
    expect(searchTokens('jan  05')).toEqual(['JAN', '05']);
    expect(searchTokens(' - ')).toEqual([]);
  });

  it('N168: takes a strike as the chain writes it, and a pair with a slash', () => {
    expect(searchTokens('1,300')).toEqual(['1300']);
    expect(searchTokens('1,300.50 p')).toEqual(['1300.5', 'P']);
    expect(searchTokens('1300C')).toEqual(['1300', 'C']);
    expect(searchTokens('XYZ/USDC')).toEqual(['XYZ', 'USDC']);
    const puts = ['XYZ-20270105-1000-P', 'XYZ-20270326-1000-P'];
    for (const q of ['1,000 P', '1000P', '1,000.00 put']) expect(found(q).sort()).toEqual(puts);
    expect(found('XYZUSDC')).toEqual(['XYZ-USDC']);
    // As with a dash: every contract is quoted in USDC, the pair comes first.
    expect(found('xyz/usdc')).toEqual(found('xyz-usdc'));
    expect(found('xyz/usdc')[0]).toBe('XYZ-USDC');
  });

  it("an option's words come from its definition: kind, side, strike and expiry", () => {
    const w = instrumentWords(option(10, JAN05, '20270105', '1000', 'Call'));
    for (const x of [
      'XYZ',
      '20270105',
      '1000',
      'C',
      'CALL',
      'OPTION',
      '2027',
      '01',
      '05',
      '5',
      'JAN',
      'JANUARY',
    ])
      expect(w).toContain(x);
    expect(instrumentWords(inst(3, 'XYZ-PERP', 'Perpetual'))).toEqual(
      expect.arrayContaining(['PERP', 'PERPETUAL']),
    );
  });

  it('every token must match, in any order and any case (the QA queries)', () => {
    expect(found('1000')).toEqual([
      'XYZ-20270105-1000-C',
      'XYZ-20270105-1000-P',
      'XYZ-20270105-10000-C',
      'XYZ-20270326-1000-C',
      'XYZ-20270326-1000-P',
    ]);
    for (const q of ['1000 c', 'C-1000', 'c 1000', '1000 CALL', 'call 1000']) {
      expect(found(q)).toEqual([
        'XYZ-20270105-1000-C',
        'XYZ-20270105-10000-C',
        'XYZ-20270326-1000-C',
      ]);
    }
    expect(found('p 1000')).toEqual(['XYZ-20270105-1000-P', 'XYZ-20270326-1000-P']);
    expect(found('put')).toEqual([
      'XYZ-20270105-1000-P',
      'XYZ-20270326-1000-P',
      'XYZ-20270326-1500-P',
    ]);
    // `jan 1000`: January's 1000 strikes (the 10000 starts with 1000 too).
    expect(found('jan 1000')).toEqual([
      'XYZ-20270105-1000-C',
      'XYZ-20270105-1000-P',
      'XYZ-20270105-10000-C',
    ]);
    // The expiry as YYYYMMDD, as "05 jan" and "jan 05", as the month alone.
    const jan = [
      'XYZ-20270105-1000-C',
      'XYZ-20270105-1000-P',
      'XYZ-20270105-1050-C',
      'XYZ-20270105-10000-C',
    ];
    expect(found('20270105')).toEqual(jan);
    expect(found('05 jan')).toEqual(jan);
    expect(found('Jan 05')).toEqual(jan);
    expect(found('jan')).toEqual(jan);
    expect(found('january 5')).toEqual(jan);
    // The future and the options of March 26 share the date.
    expect(found('mar 26 fut')).toEqual(['XYZ-20270326']);
    expect(found('perp')).toEqual(['XYZ-PERP']);
    expect(found('perpetual')).toEqual(['XYZ-PERP']);
    expect(found('spot')).toEqual(['XYZ-USDC']);
    expect(found('future')).toEqual(['XYZ-20270326']);
    // One letter is a whole word: `c` is a call, not the C of USDC.
    expect(found('c')).not.toContain('XYZ-USDC');
    expect(found('1000 c jan p')).toEqual([]);
    expect(found('nothing')).toEqual([]);
  });

  it('ranks the exact symbol, then symbol prefixes, then the rest', () => {
    const r = (q: string, id: number) => matchRank(LIST.find((i) => i.id === id) as Instrument, q);
    expect(r('xyz-20270326', 2)).toBe(0);
    expect(r('XYZ-20270326', 20)).toBe(1);
    expect(r('1000 c', 10)).toBe(2);
    expect(r('jan 1000', 10)).toBe(3);
    expect(r('jan 1000', 20)).toBeNull();
    // The future is the exact match: first, ahead of the options listed before it.
    const rows = navigatorRows(LIST, 'XYZ-20270326');
    expect(rows[0]).toEqual({ kind: 'header', label: 'Futures', count: 1 });
    expect(rows[1]?.kind === 'instrument' && rows[1].instrument.symbol).toBe('XYZ-20270326');
    // `perp` is a symbol part of the perpetual (2), `perpetual` only its kind (3): both found.
    expect(r('perp', 3)).toBe(2);
    expect(r('perpetual', 3)).toBe(3);
  });

  it('in the navigator: Enter takes the best match; the empty state is kept', () => {
    const net = new FakeNet();
    const c = new MarketClient({
      url: 'u',
      token: 't',
      socket: net.factory,
      timers: new FakeTimers(),
    });
    c.start();
    const s = net.last();
    s.open();
    s.emit({
      type: 'welcome',
      protocol: 1,
      feed: 1,
      heartbeatMs: 1000,
      account: 7,
      runId: 'r',
      cashDecimals: 6,
      xyzQuantum: '0.001',
    });
    c.watch('definitions');
    s.emit({ type: 'definitionsEnd', id: (s.sent[1] as { id: number }).id, defSeq: '0' });
    s.emit(
      definition(4, 'XYZ-20270326-2000-C', 'Option', 1, {
        expiry: MAR26,
        strike: '2000',
        putCall: 'Call',
      }),
    );
    s.emit(
      definition(5, 'XYZ-20270326-2000-P', 'Option', 2, {
        expiry: MAR26,
        strike: '2000',
        putCall: 'Put',
      }),
    );
    s.emit(definition(2, 'XYZ-20270326', 'Future', 3, { expiry: MAR26 }));
    let picked: number | null = null;
    render(<Navigator store={c.store} selected={null} onSelect={(id) => (picked = id)} />);
    const search = screen.getByRole('combobox', { name: 'search instruments' });
    fireEvent.change(search, { target: { value: 'P-2000' } });
    fireEvent.keyDown(search, { key: 'Enter' });
    expect(picked).toBe(5);
    fireEvent.change(search, { target: { value: 'xyz 20270326' } });
    fireEvent.keyDown(search, { key: 'Enter' });
    expect(picked).toBe(2);
    // ArrowDown still walks the options, the best first.
    fireEvent.keyDown(search, { key: 'ArrowDown' });
    expect(search.getAttribute('aria-activedescendant')).toMatch(/-i2$/);
    fireEvent.change(search, { target: { value: 'jan 1000' } });
    expect(screen.getByText('No symbol contains "jan 1000"')).toBeTruthy();
  });
});
