// @vitest-environment jsdom
// XM8-17: the compact header's stream count and the oscillator axis labels.
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { cleanup, render, screen, within } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { MarketClient } from '../src/client/market';
import { Clock } from '../src/ui/Clock';
import { Ladder } from '../src/ui/Ladder';
import { daysTo, formatDaysGeometry, formatDaysTo } from '../src/units';
import { definition, FakeNet, FakeTimers, released } from './fake';
import {
  axisMoved,
  placedTags,
  rangeWithLevels,
  tickLabelsClearOf,
} from '../src/ui/chart/geometry';
import { StreamIndicator, StreamSummary, streamDisplay, type StreamDisplay } from '../src/ui/Shell';

afterEach(cleanup);

function connected() {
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
  client.watch('all');
  const sub = (s.sent as { type: string; id: number }[]).find((m) => m.type === 'subscribe');
  s.emit({ type: 'definitionsEnd', id: sub?.id ?? 0, defSeq: '0' });
  return { client, s };
}

const summary = (market: StreamDisplay, orders: StreamDisplay) => {
  const { container } = render(
    <StreamSummary
      streams={[
        ['market', market],
        ['orders', orders],
      ]}
    />,
  );
  const e = container.firstElementChild as HTMLElement;
  return { count: e.textContent, colour: e.dataset.state, title: e.title };
};

describe('the stream display state', () => {
  it('is the connection state, or reconnecting / sealing with a retry', () => {
    expect(streamDisplay('open', null, false)).toBe('open');
    expect(streamDisplay('connecting', null, false)).toBe('connecting');
    expect(streamDisplay('disconnected', null, false)).toBe('disconnected');
    expect(streamDisplay('disconnected', 5_000, false)).toBe('reconnecting');
    expect(streamDisplay('disconnected', 5_000, true)).toBe('sealing');
  });
});

describe('the compact stream status', () => {
  it('both live: 2/2, live', () => {
    expect(summary('open', 'open')).toEqual({
      count: '2/2',
      colour: 'open',
      title: 'market live, orders live',
    });
  });

  it('both connecting at start-up: 0/2, amber as the wide indicators', () => {
    expect(summary('connecting', 'connecting')).toMatchObject({
      count: '0/2',
      colour: 'connecting',
    });
  });

  it('one down with no reconnect: red', () => {
    expect(summary('open', 'disconnected')).toEqual({
      count: '1/2',
      colour: 'disconnected',
      title: 'market live, orders down',
    });
  });

  it('reconnecting: amber, and named so in the title', () => {
    expect(summary('reconnecting', 'reconnecting')).toEqual({
      count: '0/2',
      colour: 'connecting',
      title: 'market reconnecting, orders reconnecting',
    });
  });

  it('waiting for the run: amber, and named so in the title', () => {
    expect(summary('open', 'sealing')).toEqual({
      count: '1/2',
      colour: 'connecting',
      title: 'market live, orders waiting for the run',
    });
  });

  it('the wide indicator reads the same states', () => {
    render(<StreamIndicator label="orders" state="disconnected" retryAt={0} sealWait />);
    // The status region, the title and the words all say it.
    expect(screen.getByRole('status').textContent).toBe('orders waiting for the run');
    expect(screen.getByTitle('orders connection: waiting for the run')).toBeTruthy();
  });
});

describe('MACD tick labels clear of the value tags', () => {
  const o = { tagPx: 17, clearPx: 13, mid: 0 };
  // 10 px a point: price 2 is at y 0, 0 at y 20.
  const at = (p: number) => 20 - p * 10;

  it('leaves out a tick only where it touches a drawn tag', () => {
    // A tag at 1.5 (y 5): 2.00 and 1.00 are 5 px away; 0.00 is 15 px, clear.
    expect(tickLabelsClearOf([0, 1, 2], at, [at(1.5)], o, 2)).toEqual(['0.00', '', '']);
  });

  it('keeps 0.00 with two tags 20 px apart, 34 px above it (the review sweep, sample 14)', () => {
    const y = (p: number) => 64.1 - 113.1 * p;
    expect(tickLabelsClearOf([0, 0.2, 0.4], y, [9.8, 30.1], { ...o, mid: 55 }, 2)).toEqual([
      '0.00',
      '',
      '',
    ]);
  });

  it('moves only the farther of two close tags, one tag height from the other', () => {
    expect(placedTags([100, 102], 0, 17)).toEqual([100, 117]);
    expect(placedTags([100, 102], 200, 17)).toEqual([85, 102]);
    expect(placedTags([100, 130], 0, 17)).toEqual([100, 130]);
  });

  it('with no tags or no coordinate, every label shows', () => {
    expect(tickLabelsClearOf([1, 2], () => null, [5], o, 2)).toEqual(['1.00', '2.00']);
    expect(tickLabelsClearOf([1, 2], at, [], o, 2)).toEqual(['1.00', '2.00']);
  });

  it('remakes the labels only past 2 px, or when a tag comes or goes', () => {
    expect(axisMoved(null, [10])).toBe(true);
    expect(axisMoved([10, 20], [11.9, 18.1])).toBe(false);
    expect(axisMoved([10, 20], [10, 22.5])).toBe(true);
    expect(axisMoved([10, 20], [10])).toBe(true);
  });
});

describe('the RSI scale', () => {
  it('always holds 30 to 70, so both level tags stand in the pane', () => {
    const r = (minValue: number, maxValue: number) => ({ priceRange: { minValue, maxValue } });
    expect(rangeWithLevels(r(40, 60), [70, 30]).priceRange).toEqual({ minValue: 30, maxValue: 70 });
    expect(rangeWithLevels(r(20, 85), [70, 30]).priceRange).toEqual({ minValue: 20, maxValue: 85 });
    expect(rangeWithLevels(null, [70, 30]).priceRange).toEqual({ minValue: 30, maxValue: 70 });
  });
});

describe('the chain lower panels', () => {
  const css = readFileSync(join(process.cwd(), 'src/ui/OptionsChain.module.css'), 'utf8');
  it('the term chart never shrinks; only its rows scroll', () => {
    expect(css).toMatch(/\.term > :not\(\.termRows\) \{\s*flex: none/);
    expect(css).toMatch(/\.termRows \{\s*flex: 1 1 0;\s*min-height: 0;\s*overflow-y: auto/);
  });
  it('stacked (under 1024 px) the smile plot keeps 180 px', () => {
    const narrow = css.split('@media (width < 1024px) {')[1]?.split('\n}')[0] ?? '';
    expect(narrow).toMatch(/\.smileChart > \.chartHost \{\s*min-height: 180px/);
  });
});

describe('the focus ring of a box that scrolls on its own (QA N48)', () => {
  it.each([
    ['OptionsChain', 'termRows'],
    ['Trading', 'marginBody'],
    ['Portfolio', 'sideColumn'],
    ['Book', 'tapeRows'],
  ])('%s .%s: drawn inside, where its panel does not clip it', (file, box) => {
    const css = readFileSync(join(process.cwd(), `src/ui/${file}.module.css`), 'utf8');
    expect(css).toContain(`.${box}:focus-visible {\n  outline-offset: -2px;\n}`);
  });
});

describe('names on generic elements', () => {
  it('no element whose role forbids a name (span, div, p…) carries an aria-label without a role', () => {
    const files = readdirSync(join(process.cwd(), 'src/ui'), { recursive: true })
      .map(String)
      .filter((f) => f.endsWith('.tsx'));
    const bare: string[] = [];
    for (const f of files) {
      const src = readFileSync(join(process.cwd(), 'src/ui', f), 'utf8');
      for (const m of src.matchAll(
        /<(span|div|p|strong|em|small|b|i|code|pre)\b((?:[^<>]|=>|\{[^{}]*\})*?)\/?>/gs,
      )) {
        const attrs = m[2] ?? '';
        if (attrs.includes('aria-label') && !attrs.includes('role='))
          bare.push(`${f}: ${attrs.trim().slice(0, 60)}`);
      }
    }
    expect(bare).toEqual([]);
  });

  it('the clock is a named group', () => {
    const { client } = connected();
    render(<Clock store={client.store} />);
    expect(screen.getByRole('group', { name: 'clock' })).toBeTruthy();
  });
});

describe('the depth ladder', () => {
  const book = (contractSize: string) => {
    const { client, s } = connected();
    s.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1, { contractSize }));
    s.emit({
      type: 'bookDelta',
      ...released(2),
      instrument: 42,
      instSeq: '1',
      levels: [
        { side: 'bid', price: '2000', qty: '10' },
        { side: 'ask', price: '2001', qty: '5' },
      ],
    });
    return render(<Ladder store={client.store} id={42} />);
  };

  it('each side table carries its own column heads; the visible heads are hidden from readers', () => {
    const { container } = book('1');
    const tables = [...container.querySelectorAll('table')];
    expect(tables[0]?.getAttribute('aria-hidden')).toBe('true');
    for (const name of ['Asks (sell orders)', 'Bids (buy orders)']) {
      const t = screen.getByRole('table', { name });
      const heads = within(t).getAllByRole('columnheader');
      expect(heads.map((h) => h.textContent)).toEqual(['Price USDC', 'Size XYZ', 'Total XYZ']);
      expect(heads.every((h) => h.getAttribute('scope') === 'col')).toBe(true);
      expect(within(t).getAllByRole('cell').length).toBeGreaterThan(0);
    }
  });

  it("with a 0.01 contract the sizes are still in XYZ; the title gives the ticket's contracts", () => {
    // QA batch 4: one unit on every instrument (10 lots of 0.01 x 0.01 XYZ: 0.0010 XYZ).
    const { container } = book('0.01');
    const t = screen.getByRole('table', { name: 'Bids (buy orders)' });
    const heads = within(t).getAllByRole('columnheader');
    expect(heads.map((h) => h.textContent)).toEqual(['Price USDC', 'Size XYZ', 'Total XYZ']);
    expect(heads[1]?.title).toBe('In XYZ; on the ticket Quantity counts contracts: 1 = 0.01 XYZ');
    const visible = [
      ...(container.querySelector('table[aria-hidden]')?.querySelectorAll('th') ?? []),
    ];
    expect(visible.map((h) => h.textContent.trim())).toEqual([
      'Price USDC',
      'Size XYZ',
      'Total XYZ',
    ]);
    expect(within(t).getAllByRole('cell')[1]?.textContent).toBe('0.0010');
  });
});

describe('days to an expiry', () => {
  const DAY = 86_400_000_000_000n;
  it('floors everywhere: the strip and the term axis read the same day count', () => {
    const now = 0n;
    const then = 24n * DAY + 22n * 3_600_000_000_000n; // 24d 22h
    expect(daysTo(then, now)).toBe(24n);
    expect(formatDaysTo(then, now)).toBe('24d');
    expect(formatDaysGeometry(24.9)).toBe('24d');
    expect(formatDaysTo(now - 1n, now)).toBe('0d');
    expect(formatDaysGeometry(-0.5)).toBe('0d');
    expect(formatDaysTo(DAY / 2n, now)).toBe('0d');
  });
});
