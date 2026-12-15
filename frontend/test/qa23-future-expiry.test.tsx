// @vitest-environment jsdom
// QA round 23. Item 80: a dated future's header had no expiry, no time
// left, no basis and no settlement; it now shows them next to Mark, the
// time left on the simulated clock as the options chain counts it, each
// value at a fixed least width. Item 81: a market option ticket showed
// "Premium —"; it now walks the book as the perpetual's notional does.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import type { Instrument } from '../src/store/market';
import { walkBook } from '../src/store/pnl';
import { optionPreview, optionPreviewOfPremium } from '../src/store/optionTicket';
import { statWidths, TopBar } from '../src/ui/Shell';
import { thinBookNote, TicketPanel } from '../src/ui/Trading';
import {
  exact,
  formatBasis,
  formatExact,
  formatExpiryLeft,
  formatExpiryUtc,
  publishedFromWire,
  settlementSpan,
  settlementText,
} from '../src/units';
import { definition, FakeNet, FakeTimers, released } from './fake';

afterEach(cleanup);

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
const sessionInfo = {
  type: 'sessionInfo',
  session: 3,
  account: 7,
  cod: 'on',
  cashDecimals: 6,
  xyzQuantum: '0.001',
};

const MS = 1_000_000n;
const M = 60_000_000_000n;
const H = 60n * M;
const D = 24n * H;
/** XYZ-20270108 expires 2027-01-08 08:00 UTC. */
const EXPIRY = BigInt(Date.UTC(2027, 0, 8, 8, 0)) * MS;
const FUT = 5;
const PERP = 6;

function clients() {
  const net = new FakeNet();
  const options = { url: 'u', token: 't', socket: net.factory, timers: new FakeTimers() };
  const market = new MarketClient(options);
  const orders = new OrdersClient(options);
  market.start();
  const ms = net.last();
  orders.start();
  const os = net.last();
  ms.open();
  ms.emit(welcome);
  return { market, orders, ms, os };
}

/** A release at simulated time `t` (ns), so the store's clock reads `t`. */
const at = (feedSeq: number, t: bigint) => ({ ...released(feedSeq), releaseT: String(t) });

function future(window = 300_000n * MS) {
  const c = clients();
  c.ms.emit(
    definition(FUT, 'XYZ-20270108', 'Future', 1, {
      tick: '0.01',
      lot: '1',
      expiry: String(EXPIRY),
      settlementWindow: String(window),
    }),
  );
  c.ms.emit(definition(PERP, 'XYZ-PERP', 'Perpetual', 2, { tick: '0.01', lot: '1' }));
  c.market.watchInstrument(FUT);
  c.market.watch('reference');
  c.ms.emit({
    type: 'bookSnapshot',
    ...at(2, EXPIRY - 3n * D - 7n * H - 30n * M),
    instrument: FUT,
    instSeq: '1',
    part: 0,
    lastPart: true,
    levels: [],
  });
  return c;
}

const index = (c: ReturnType<typeof clients>, feedSeq: number, t: bigint, value: string) => {
  c.ms.emit({
    type: 'refSnapshot',
    ...at(feedSeq, t),
    refSeq: String(feedSeq),
    index: { eventT: '1', value, stale: false },
    forwards: [],
    fixings: [],
  });
};

const markAt = (
  c: ReturnType<typeof clients>,
  feedSeq: number,
  instSeq: number,
  t: bigint,
  value: string,
) => {
  c.ms.emit({
    type: 'mark',
    ...at(feedSeq, t),
    instrument: FUT,
    instSeq: String(instSeq),
    eventT: String(t),
    value,
  });
};

function header(c: ReturnType<typeof clients>, id: number) {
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

const stat = (label: string) => screen.getByText(label).parentElement as HTMLElement;
const value = (label: string) => stat(label).lastElementChild as HTMLElement;
/** The expiry's value in one of its forms: the date and time, or under 1280 px the day. */
const expiry = (form: 'long' | 'short') =>
  [...value('Expiry').childNodes]
    .filter((n) => !(n instanceof HTMLElement && (n.dataset.expiry ?? form) !== form))
    .map((n) => n.textContent)
    .join('');
const appCss = readFileSync(join(__dirname, '../src/ui/App.module.css'), 'utf8');

describe('80: the text of a future header', () => {
  it('the expiry to the minute in UTC, and the time left as the funding countdown', () => {
    expect(formatExpiryUtc(EXPIRY)).toBe('2027-01-08 08:00 UTC');
    expect(formatExpiryLeft(EXPIRY, EXPIRY - 3n * D - 7n * H - 30n * M)).toBe('3d 7h');
    expect(formatExpiryLeft(EXPIRY, EXPIRY - 7n * H - 5n * M)).toBe('7h 05m');
    expect(formatExpiryLeft(EXPIRY, EXPIRY - 30_000_000_000n)).toBe('<1m');
    expect(formatExpiryLeft(EXPIRY, EXPIRY)).toBe('expired');
    expect(formatExpiryLeft(EXPIRY, EXPIRY + M)).toBe('expired');
  });

  it('the basis is mark minus index with its sign, and in basis points of the index', () => {
    const p = publishedFromWire;
    expect(formatBasis(p('1001.25'), p('1000'), 2)).toBe('+1.25 · +12.5 bps');
    expect(formatBasis(p('998.7'), p('1000'), 2)).toBe('-1.30 · -13.0 bps');
    expect(formatBasis(p('1000.000001'), p('1000'), 2)).toBe('0.00 · 0.0 bps');
    expect(formatBasis(p('5'), p('0'), 2)).toBeNull();
  });

  it('the settlement window as text', () => {
    expect(settlementSpan(300_000n * MS)).toBe('5 min');
    expect(settlementSpan(30_000n * MS)).toBe('30 s');
    expect(settlementText(300_000n * MS)).toBe('Cash · index TWAP, last 5 min');
  });
});

describe('80: a dated future shows its expiry, time left, basis and settlement', () => {
  it('next to Mark, with the settlement in cash at the index TWAP in the titles', () => {
    const c = future();
    const t = EXPIRY - 3n * D - 7n * H - 30n * M;
    index(c, 3, t, '1000');
    markAt(c, 4, 1, t, '1001.254');
    header(c, FUT);
    expect(expiry('long')).toBe('2027-01-08 08:00 UTC · 3d 7h');
    expect(expiry('short')).toBe('08 Jan · 3d 7h');
    expect(stat('Basis').textContent).toBe('Basis+1.25 · +12.5 bps');
    expect(stat('Settlement').textContent).toBe('SettlementCash · index TWAP, last 5 min');
    const expiryTitle = stat('Expiry').getAttribute('title') ?? '';
    expect(expiryTitle).toContain('Expiry 2027-01-08 08:00 UTC, in 3d 7h on the simulated clock');
    expect(expiryTitle).toContain('Settles in cash in USDC at expiry');
    expect(stat('Settlement').getAttribute('title')).toBe(
      'Settles in cash in USDC at expiry, at the index TWAP of the fixings in the last 5 min before it (ECON 7, 9); the options of this expiry settle at the same price',
    );
    expect(stat('Basis').getAttribute('title')).toBe(
      'Basis +1.25 · +12.5 bps: mark 1,001.25 minus index 1,000.00, with its basis points of the index',
    );
    // In order: Mark, then the future's own stats, before Index and the
    // run's; the settlement before the run's volume (QA 84: the priority
    // order in which the narrow header keeps them).
    const stats = ['Mark', 'Expiry', 'Basis', 'Index', 'Run change', 'Settlement', 'Run volume'];
    const labels = [...document.querySelectorAll('header [title] > span:first-child')]
      .map((s) => s.textContent.replace(' (since this client connected)', ''))
      .filter((l) => stats.includes(l));
    expect(labels).toEqual(stats);
  });

  it('counts down on the simulated clock and expires; no value moves the stats after it', () => {
    const c = future();
    const t = EXPIRY - 3n * D - 7n * H - 30n * M;
    index(c, 3, t, '1000');
    markAt(c, 4, 1, t, '1001.25');
    header(c, FUT);
    const w = statWidths(2);
    const widths = () =>
      ['Mark', 'Expiry', 'Basis', 'Index', 'Run change', 'Run volume'].map(
        (l) => value(l).style.minWidth,
      );
    const before = widths();
    expect(before).toEqual([
      `${String(w.price)}ch`,
      '',
      `${String(w.basis)}ch`,
      `${String(w.price)}ch`,
      `${String(w.change)}ch`,
      `${String(w.volume)}ch`,
    ]);
    // The widths hold the longest text of each value at 2 decimals.
    // The expiry's least width is in the CSS: it changes with its form
    // (QA 84: the day alone when the full form would cost a stat).
    expect(appCss).toMatch(/\.expiryValue \{\s*min-width: 31\.5ch;/);
    expect(appCss).toMatch(
      /\.ticker\[data-expiry-form='short'\] \.expiryValue \{\s*min-width: 17\.5ch;/,
    );
    expect('2027-01-08 08:00 UTC · 364d 23h'.length).toBeLessThanOrEqual(31);
    expect('08 Jan · 364d 23h'.length).toBeLessThanOrEqual(17);
    expect(value('Expiry').className).toMatch(/expiryValue/);
    expect('-99.99 · -999.9 bps'.length).toBeLessThanOrEqual(w.basis);
    expect('9,999.99'.length).toBeLessThanOrEqual(w.price);
    expect('-999.99 -99.99%'.length).toBeLessThanOrEqual(w.change);
    // A later release moves the clock: a minute later, then past expiry.
    act(() => {
      markAt(c, 5, 2, EXPIRY - 7n * H - 5n * M, '998.7');
    });
    expect(expiry('long')).toBe('2027-01-08 08:00 UTC · 7h 05m');
    expect(stat('Basis').textContent).toBe('Basis-1.30 · -13.0 bps');
    expect(widths()).toEqual(before);
    act(() => {
      markAt(c, 6, 3, EXPIRY + M, '1000');
    });
    expect(expiry('long')).toBe('2027-01-08 08:00 UTC · expired');
    expect(expiry('short')).toBe('08 Jan · expired');
    expect(stat('Expiry').getAttribute('title')).toMatch(
      /^Expiry 2027-01-08 08:00 UTC, expired on/,
    );
    expect(widths()).toEqual(before);
  });

  it('dashes before the mark and the index, never a missing stat', () => {
    const c = future();
    header(c, FUT);
    expect(stat('Basis').textContent).toBe('Basis—');
    expect(expiry('long')).toBe('2027-01-08 08:00 UTC · 3d 7h');
    expect(expiry('short')).toBe('08 Jan · 3d 7h');
  });

  it('a perpetual has none of them', () => {
    const c = future();
    header(c, PERP);
    expect(screen.getByText('Mark')).toBeTruthy();
    expect(screen.queryByText('Expiry')).toBeNull();
    expect(screen.queryByText('Basis')).toBeNull();
    expect(screen.queryByText('Settlement')).toBeNull();
  });
});

const OPT = 100;

/** XYZ-20270105-1000-C: multiplier 0.1, tick 0.05, whole contracts; an open session. */
function option(levels: readonly { side: string; price: string; qty: string }[]) {
  const c = clients();
  c.ms.emit(
    definition(OPT, 'XYZ-20270105-1000-C', 'Option', 1, {
      tick: '0.05',
      lot: '1',
      contractSize: '0.1',
      expiry: String(EXPIRY - 3n * D),
      strike: '1000',
      putCall: 'Call',
    }),
  );
  c.market.watchInstrument(OPT);
  c.ms.emit({
    type: 'bookSnapshot',
    ...released(2),
    instrument: OPT,
    instSeq: '1',
    part: 0,
    lastPart: true,
    levels,
  });
  c.os.open();
  c.os.emit(welcome);
  c.orders.openSession('on');
  c.os.emit(sessionInfo);
  render(
    <TicketPanel
      orders={c.orders}
      instrument={c.market.store.instrument(OPT) as Instrument}
      market={c.market.store}
    />,
  );
  return c;
}

const row = (label: string) => screen.getByText(label).parentElement?.lastElementChild;
const qty = (v: string) => {
  fireEvent.change(screen.getByLabelText('quantity'), { target: { value: v } });
};

describe('81: a market option ticket estimates its premium on the book', () => {
  // Asks: 2 at 9.50 and 5 at 10.00 (ticks of 0.05); no bids.
  const asks = [
    { side: 'ask', price: '190', qty: '2' },
    { side: 'ask', price: '200', qty: '5' },
  ];

  it('walks the asks for a buy: 2 x 9.50 x 0.1 + 1 x 10.00 x 0.1', () => {
    option(asks);
    fireEvent.click(screen.getByText('Market'));
    qty('3');
    expect(screen.queryByText('Premium')).toBeNull();
    expect(row('Premium (est.)')?.textContent).toBe('2.90 USDC');
    expect(row('Premium (est.)')?.getAttribute('title')).toBe('2.900 USDC');
    // The long's max loss is the premium; break-even at the average price.
    expect(row('Max loss (long)')?.textContent).toBe('2.90 USDC');
    expect(row('Break-even at expiry')?.textContent).toBe('1,009.67');
  });

  it('says how much the book fills when it is thinner than the quantity', () => {
    option(asks);
    fireEvent.click(screen.getByText('Market'));
    qty('8');
    const v = row('Premium (est.)');
    // 2 x 0.95 + 5 x 1.00: what the asks hold, and how much of the 8.
    expect(v?.textContent).toMatch(/^6\.90 USDC {2}7 of 8\. /);
    expect(v?.getAttribute('title')).toBe(
      "6.900 USDC. The book's asks hold 7 of 8: the estimate is for those; a market order's unfilled rest is cancelled",
    );
    // QA 86: the max loss and break-even are for the 7 the book fills, as
    // the fee and margin estimates are.
    expect(row('Max loss (long)')?.textContent).toBe('6.90 USDC');
    expect(row('Max loss (long)')?.getAttribute('title')).toMatch(
      /, for the 7 of 8 the book fills$/,
    );
  });

  it('"—" only when the side has no liquidity: a sell into no bids', () => {
    option(asks);
    fireEvent.click(screen.getByText('Market'));
    fireEvent.click(screen.getByText('Sell'));
    qty('3');
    expect(row('Premium (est.)')?.textContent).toBe('—');
  });

  it('the limit ticket keeps its exact premium', () => {
    option(asks);
    fireEvent.change(screen.getByLabelText('price'), { target: { value: '9.50' } });
    qty('3');
    expect(row('Premium')?.textContent).toBe('2.85 USDC');
  });
});

describe('81: the shared book walk', () => {
  const i = {
    tick: publishedFromWire('0.05'),
    lot: publishedFromWire('1'),
    contractSize: publishedFromWire('0.1'),
  };
  const levels = [
    { price: 190n, qty: 2n },
    { price: 200n, qty: 5n },
  ];

  it('fills, falls short, or finds nothing', () => {
    const full = walkBook(levels, 3n, i);
    expect(full && formatExact(full.cash, 2)).toBe('2.90');
    expect(full && [full.filled, full.wanted]).toEqual([3n, 3n]);
    const thin = walkBook(levels, 8n, i);
    expect(thin && [formatExact(thin.cash, 2), thin.filled, thin.wanted]).toEqual(['6.90', 7n, 8n]);
    expect(walkBook([], 3n, i)).toBeNull();
    expect(walkBook(undefined, 3n, i)).toBeNull();
    expect(walkBook(levels, 0n, i)).toBeNull();
  });

  it('a premium from the book gives the figures of its average price', () => {
    const o = {
      ...i,
      strike: publishedFromWire('1000'),
      putCall: 'Put',
    } as unknown as Instrument;
    // One contract at 9.50: as the limit ticket at 9.50.
    const walked = optionPreviewOfPremium(o, 'sell', exact(publishedFromWire('0.95')), 1n);
    const limit = optionPreview(o, 'sell', 190n, 1n);
    expect(walked && formatExact(walked.breakEven, 2)).toBe(formatExact(limit.breakEven, 2));
    expect(walked && walked.maxLoss && formatExact(walked.maxLoss, 2)).toBe(
      limit.maxLoss && formatExact(limit.maxLoss, 2),
    );
    expect(thinBookNote(null, o, true)).toBeNull();
  });
});
