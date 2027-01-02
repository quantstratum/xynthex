// @vitest-environment jsdom
// The actors of the next runs (ADR 0033 section 3), changed in the panel.
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { Drafts } from '../src/admin/ActorForm';
import { Actors } from '../src/admin/Actors';
import { grouped } from '../src/admin/api';
import {
  conflictsOf,
  FIELDS,
  differences,
  freeNames,
  inventoryOf,
  linesOf,
  lowInventory,
  lowInventoryWith,
  newDesk,
  ordersASecond,
  parse,
  problemText,
  shownOf,
  valueAt,
  withBooks,
  withFreeSpread,
  withValue,
  type Config,
  type Entry,
  type Roster,
} from '../src/admin/roster';
import type { Actor, Live, Venue } from '../src/admin/venue';
import { shiftPoint, wholeNumber } from '../src/units';

const maker = (book: string, halfSpread = '0.0005'): Config => ({
  type: 'maker',
  book,
  levels: 10,
  step: 2,
  size: 100,
  sizeStep: 0,
  halfSpread,
  skew: '0.0005',
  limit: 5000,
  requoteMove: '0',
  refillNs: 5_000_000,
  fairWeight: '0',
  pastLimit: 0,
});
const retail: Config = {
  type: 'retail',
  meanGapNs: 100_000_000,
  minLots: 1,
  maxLots: 2,
  buyPerMille: 525,
  spot: 95,
  future: 1,
  perpetual: 0,
  option: 0,
};
const entry = (id: string, actor: Config, enabled = true): Entry => ({
  id,
  name: id,
  enabled,
  actor,
});
const factory = [
  entry('mm-spot-2', maker('spot')),
  entry('mm-fut-2', maker('future')),
  entry('retail-1', retail),
];
const roster = (actors: readonly Entry[] = factory, more: Partial<Roster> = {}): Roster => ({
  revision: '3',
  source: 'stored',
  actors,
  factory,
  running: { revision: '3', source: 'stored', actors: factory },
  problem: null,
  limits: { ordersPerSecond: 7300 },
  ordersPerSecond: { all: 1590, base: 1420 },
  ...more,
});
const actor = (id: number, name: string, family: Actor['family'], of?: string): Actor => ({
  id,
  name,
  family,
  kind: 'Linear',
  book: name.includes('fut') ? 'Future 1' : 'XYZ spot',
  params: [{ name: 'Levels', value: '10', unit: 'a side' }],
  ...(of === undefined ? {} : { entry: of }),
});
const actors = [
  actor(11, 'mm-spot-1', 'marketMaker'),
  actor(10_001, 'mm-spot-2', 'marketMaker', 'mm-spot-2'),
  actor(10_009, 'mm-fut-2.f1', 'marketMaker', 'mm-fut-2'),
  actor(10_017, 'mm-fut-2.f2', 'marketMaker', 'mm-fut-2'),
  actor(1001, 'retail-1', 'retail', 'retail-1'),
];
const live: Live = {
  reading: {
    now: { run: { runId: 'r-1', phase: 'live' }, venue: { runId: 'r-1', actors }, users: [] },
    before: null,
    at: 0,
  },
  failed: null,
  retry: () => undefined,
};

/** The page as the panel shows it, which keeps what is not saved. */
function Kept({ live, away = false }: { live: Live; away?: boolean }) {
  const [drafts, setDrafts] = useState<Drafts>(new Map());
  return away ? null : (
    <Actors live={live} drafts={drafts} onDrafts={setDrafts} onError={() => false} />
  );
}

function page(first: Roster = roster()) {
  const it = { sent: [] as { revision: string; actors: Entry[] | null }[], at: first, refuse: 0 };
  vi.stubGlobal(
    'fetch',
    vi.fn((_url: string, init?: RequestInit) => {
      if (init?.method === 'PUT' && typeof init.body === 'string') {
        const body = JSON.parse(init.body) as { revision: string; actors: Entry[] | null };
        it.sent.push(body);
        if (it.refuse === 409) it.at = { ...it.at, revision: '9' };
        if (it.refuse !== 0)
          return Promise.resolve(
            new Response(JSON.stringify({ error: 'two makers of one book', actor: null }), {
              status: it.refuse,
            }),
          );
        it.at = roster(body.actors ?? factory, {
          revision: '4',
          source: body.actors === null ? 'factory' : 'stored',
        });
      }
      return Promise.resolve(new Response(JSON.stringify(it.at)));
    }),
  );
  const shown = render(<Kept live={live} />);
  return Object.assign(it, {
    /** The next reading of the page. */
    then: (venue: Venue | null) => {
      const run = venue === null ? null : { runId: venue.runId, phase: 'live' };
      const reading = { now: { run, venue, users: [] }, before: null, at: 2000 };
      shown.rerender(<Kept live={{ ...live, reading }} />);
    },
    /** To another section, and back. */
    away: () => {
      shown.rerender(<Kept live={live} away />);
      shown.rerender(<Kept live={live} />);
    },
  });
}
const row = (name: string) => {
  const tr = screen.getByRole('button', { name }).closest('tr');
  if (tr === null) throw new Error(`no row ${name}`);
  return within(tr);
};

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('the fields', () => {
  it('show a parameter in its unit and keep what was typed exactly', () => {
    expect(shiftPoint('0.00015', 4)).toBe('1.5');
    expect(shiftPoint('1.5', -4)).toBe('0.00015');
    expect(shiftPoint('5000000', -6)).toBe('5');
    expect(shiftPoint('0', -4)).toBe('0');
    expect(wholeNumber('100000000')).toBe(100_000_000);
    expect(wholeNumber('1.5')).toBeNull();
    for (const c of [maker('spot'), retail])
      for (const f of FIELDS[c.type]) {
        const kept = parse(f, shownOf(c, f));
        expect(kept, f.key).toEqual({ value: c[f.key] });
      }
  });

  it('say the range, and refuse more decimals than the service keeps', () => {
    const [levels] = FIELDS.maker;
    const buys = FIELDS.retail.find((f) => f.key === 'buyPerMille');
    if (levels === undefined || buys === undefined) throw new Error('fields');
    const [several] = FIELDS.desk;
    if (several === undefined) throw new Error('fields');
    for (const f of [levels, several]) {
      expect(parse(f, '250')).toEqual({ value: 250 });
      expect(parse(f, '251')).toEqual({ problem: 'From 1 to 250' });
      expect(parse(f, 'x')).toEqual({ problem: 'From 1 to 250' });
    }
    expect(parse(levels, '1.5')).toEqual({ problem: 'Fewer decimals' });
    expect(parse(buys, '52.5')).toEqual({ value: 525 });
  });

  it('take a comma between thousands only', () => {
    const spread = FIELDS.maker.find((f) => f.key === 'halfSpread');
    const size = FIELDS.maker.find((f) => f.key === 'size');
    if (spread === undefined || size === undefined) throw new Error('fields');
    const wrong = { problem: 'Use a point for decimals' };
    for (const text of ['0,7', '1,5', '0,700', '1,0000', ',5'])
      expect(parse(spread, text)).toEqual(wrong);
    expect(parse(spread, '0.7')).toEqual({ value: '0.00007' });
    expect(parse(size, '1,000')).toEqual({ value: 1000 });
  });

  it('say what the service refuses of several together', () => {
    const of = (c: Config) => Object.fromEntries(conflictsOf(roster(), c, null));
    expect(of(maker('spot', '0.0009'))).toEqual({});
    expect(Object.keys(of(maker('spot')))).toEqual(['halfSpread']);
    expect(Object.keys(of(maker('perpetual', '0.0001')))).toEqual(['halfSpread']);
    expect(of({ ...maker('spot', '0.0009'), limit: 999 })).toEqual({
      limit: 'At least one whole side: 1,000 lots. Or lower the levels or the size',
    });
    // The lots past the limit hold a side too, up to the most of both.
    expect(of({ ...maker('spot', '0.0009'), limit: 999, pastLimit: 1 })).toEqual({});
    // Short of it, the message says that they count (N265).
    expect(of({ ...maker('spot', '0.0009'), limit: 1, pastLimit: 998 })).toEqual({
      limit:
        'With the lots past it, at least one whole side: 1,000 lots. Or lower the levels or the size',
    });
    expect(of({ ...maker('spot', '0.0009'), pastLimit: 999_999 })).toEqual({
      pastLimit: 'With the inventory limit, at most 1,000,000 lots',
    });
    const saved = Object.entries(maker('spot', '0.0009')).filter(([k]) => k !== 'pastLimit');
    expect(of(Object.fromEntries(saved) as Config)).toEqual({});
    expect(Object.keys(of({ ...maker('spot', '0.0009'), refillNs: 5_500_000 }))).toEqual([
      'refillNs',
    ]);
    expect(Object.keys(of({ ...maker('spot', '0.0009'), requoteMove: '0.0009' }))).toEqual([
      'requoteMove',
    ]);
    expect(Object.keys(of({ ...retail, minLots: 3, spot: 0 }))).toEqual(['maxLots', 'spot']);
    expect(Object.keys(of({ type: 'parity', package: '0.15' }))).toEqual(['package']);
    expect(of({ type: 'parity', package: '1.20' })).toEqual({});
    // A package in whole lots of both legs: one of the perpetual is 1 XYZ.
    const relation = (relations: readonly string[], size: string) =>
      of({ type: 'relation', relations, package: size }).package;
    const whole = 'Perp basis trades in steps of 1 XYZ';
    for (const size of ['0.1', '0.9', '1.5'])
      expect(relation(['calendar', 'perpBasis'], size)).toBe(whole);
    for (const size of ['1', '2.0', '5']) expect(relation(['perpBasis'], size)).toBeUndefined();
    expect(relation(['calendar', 'cashAndCarry'], '0.1')).toBeUndefined();
    // Who has the half spread, and one that is free.
    expect(of(maker('spot')).halfSpread).toBe('Taken on this book by mm-spot-2: 5.1 is free');
    expect(of(maker('perpetual', '0.0001')).halfSpread).toBe(
      "Taken on this book by the exchange's own market maker: 1.1 is free",
    );
    // An actor is not against itself.
    expect(conflictsOf(roster(), maker('spot'), 'mm-spot-2').size).toBe(0);
    // One that is off is in no book, until it is activated.
    const off = roster([...factory, entry('mm-spot-3', maker('spot', '0.0009'), false)]);
    expect(conflictsOf(off, maker('spot'), 'mm-spot-3').size).toBe(0);
  });

  it('of a market maker of several books keep each parameter exactly', () => {
    const c = newDesk(['spot', 'perpetual', 'future', 'option']);
    for (const f of FIELDS.desk)
      expect(parse(f, shownOf(c, f)), f.key).toEqual({ value: valueAt(c, f.key) });
  });

  it('say what the service refuses of a market maker of several books', () => {
    const desk = newDesk(['spot', 'future', 'option']);
    const all = newDesk(['spot', 'perpetual', 'future', 'option']);
    const of = (c: Config, key?: string, v?: unknown) =>
      Object.fromEntries(conflictsOf(roster(), key === undefined ? c : withValue(c, key, v), null));
    for (const c of [desk, all, newDesk(['spot']), newDesk(['option'])]) expect(of(c)).toEqual({});
    expect(of(desk, 'linear.size', '0.25')).toEqual({});
    expect(of(all, 'linear.size', '0.25')).toEqual({
      'linear.size': 'In steps of 1 XYZ on its books',
    });
    expect(of(desk, 'linear.limit', '4.99')).toEqual({
      'linear.limit': 'At least one whole side: 5 XYZ. Or lower the levels or the size',
    });
    // Past a thousand too.
    const wide = withValue(withValue(desk, 'linear.levels', 20), 'linear.size', '60');
    expect(of(wide, 'hedge.limit', '1000')).toEqual({
      'linear.limit': 'At least one whole side: 1,200 XYZ. Or lower the levels or the size',
    });
    expect(Object.keys(of(desk, 'linear.requoteMove', '0.00035'))).toEqual(['linear.requoteMove']);
    expect(Object.keys(of(desk, 'linear.refillNs', 1_500_000))).toEqual(['linear.refillNs']);
    expect(of(desk, 'options.limit', 9)['options.limit']).toBe('At least the size');
    expect(Object.keys(of(desk, 'options.skew', '0.4851'))).toEqual(['options.skew']);
    expect(Object.keys(of(desk, 'hedge.limit', '100.0001'))).toEqual(['hedge.limit']);
    // Six books of 1 XYZ in 100, and 10 lots in 200.
    expect(of(desk, 'linear.skew', '0.0058')).toEqual({});
    expect(of(desk, 'linear.skew', '0.0059')).toEqual({
      'linear.skew':
        'One fill would move the quotes past the half spread: lower it, or raise the limit',
    });
    expect(of(desk, 'options.skew', '0.3')).toEqual({});
    expect(Object.keys(of(desk, 'options.skew', '0.31'))).toEqual(['options.skew']);
    expect(of(desk, 'hedge.band', '101')).toEqual({ 'hedge.band': 'At most the delta limit' });
    const perp = withValue(desk, 'hedge.book', 'perpetual');
    expect(of(perp, 'hedge.band', '0.9')).toEqual({
      'hedge.band': 'At least one lot of the book it hedges in: 1 XYZ',
    });
    // Without a hedge its band is not read.
    expect(of(withValue(desk, 'hedge.book', 'none'), 'hedge.band', '101')).toEqual({});
    // Half spreads: against the makers of one book, of several, and the
    // exchange's own.
    expect(of(desk, 'linear.halfSpread', '0.0005')).toEqual({
      'linear.halfSpread': 'Taken on one of its books by mm-spot-2: 5.1 is free',
    });
    expect(of(newDesk(['perpetual']), 'linear.halfSpread', '0.0005')).toEqual({});
    expect(of(desk, 'options.halfSpread', '0.02')).toEqual({
      'options.halfSpread': "Taken on this book by the exchange's own market maker: 201 is free",
    });
    const two = roster([...factory, entry('mm-desk-1', desk)]);
    const maker35 = maker('spot', '0.00035');
    expect(conflictsOf(two, maker35, null).get('halfSpread')).toMatch(/by mm-desk-1/);
    expect(conflictsOf(two, desk, 'mm-desk-1').size).toBe(0);
    const next = withFreeSpread(two, desk);
    expect(valueAt(next, 'linear.halfSpread')).toBe('0.00036');
    expect(valueAt(next, 'options.halfSpread')).toBe('0.0151');
    expect(freeNames(two, desk, 1)).toEqual(['mm-desk-2']);
    expect(freeNames(roster(), desk, 1)).toEqual(['mm-desk-1']);
  });

  it('are compared with those of the build, by name', () => {
    const options = entry('mm-options-2', newDesk(['option']));
    const mine = ['a', 'b', 'c', 'd'].map((id) => entry(id, retail));
    const rows = differences(
      [entry('mm-spot-2', maker('spot', '0.0009')), entry('retail-1', retail, false), ...mine],
      [...factory, options],
    );
    expect(rows).toEqual([
      ['Added', 'mm-fut-2, mm-options-2'],
      ['Removed', 'a, b, c, 1 more'],
      ['Changed', 'mm-spot-2, retail-1'],
    ]);
    expect(differences(factory, factory)).toEqual([]);
  });

  it('count the orders of all the actors as the service does (P55)', () => {
    // The numbers of crates/xynthex-scenarios/tests/roster.rs.
    const of = (c: Config) => ordersASecond(roster(), [entry('a', c)]) - 1420;
    expect(ordersASecond(roster(), [])).toBe(1420);
    expect(of(withValue(maker('spot'), 'levels', 30))).toBe(60);
    expect(of(withValue(maker('future'), 'levels', 30))).toBe(300);
    expect(of(withValue(retail, 'meanGapNs', 50_000_000))).toBe(100);
    const parity: Config = { type: 'parity', scanNs: 1_000_000, maxPackages: 1000 };
    expect(of(parity)).toBe(25);
    const desk = withValue(newDesk(['spot', 'perpetual', 'future', 'option']), 'linear.levels', 20);
    expect(of(withValue(desk, 'options.requoteNs', 1_000_000_000))).toBe(280 + 1280);
    expect(of(desk)).toBe(280 + 256 + 87);
    expect(of(withValue(desk, 'options.halfSpread', '0.001'))).toBe(280 + 1280);
    expect(of(withValue(newDesk(['option']), 'options.halfSpread', '0.004'))).toBe(256 + 325);
    expect(ordersASecond(roster(), [entry('a', desk, false)])).toBe(1420);
  });

  it('are refused when all together would send too many orders', () => {
    const at = roster(factory, { limits: { ordersPerSecond: 1900 } });
    const fast = withValue(retail, 'meanGapNs', 50_000_000);
    // 1,420 of the base, 20 and 100 of the makers, 50 of the retail trader.
    expect(conflictsOf(at, fast, null, 3).size).toBe(0);
    expect(conflictsOf(at, fast, null, 4).get('meanGapNs')).toBe(
      'All active actors together would send about 1,990 orders a second: the most is 1,900',
    );
    // Its own orders are not counted twice, and one that is off has none.
    expect(conflictsOf(at, fast, 'retail-1').size).toBe(0);
    const off = roster([...factory, entry('d', fast, false)], {
      limits: { ordersPerSecond: 1600 },
    });
    expect(conflictsOf(off, fast, 'd').size).toBe(0);
  });

  it('say how many levels fit in the price band and in the orders a second', () => {
    const of = (c: Config, at = roster()) => Object.fromEntries(conflictsOf(at, c, null));
    // The same numbers as the service's test (tests/roster.rs).
    const deep: Config = {
      ...maker('spot', '0.0008'),
      levels: 250,
      step: 20,
      size: 10,
      sizeStep: 0,
      skew: '0.0005',
      limit: 2500,
    };
    expect(of(deep)).toEqual({
      levels: 'The farthest passes 5% from the price: at most 244 with this step',
    });
    expect(of({ ...deep, levels: 244 })).toEqual({});
    expect(of({ ...deep, levels: 245 })).not.toEqual({});
    expect(of({ ...deep, step: 10 })).toEqual({});
    // A part of a tick more is past it.
    expect(of({ ...deep, levels: 244, step: 20, skew: '0.000601' })).toEqual({
      levels: 'The farthest passes 5% from the price: at most 243 with this step',
    });
    expect(of({ ...deep, skew: '0.0493' }).skew).toBe('With the half spread, at most 500 bps');
    const several = withValue(
      withValue(withValue(newDesk(['spot', 'future']), 'linear.levels', 250), 'linear.step', 30),
      'linear.limit',
      '1000',
    );
    expect(of(several)['linear.levels']).toMatch(/^The farthest passes 5% from the price: at most/);
    // 1,420 of the base and 120 of the makers; 500 of this one, 2 a level.
    const room = (most: number) => roster(factory, { limits: { ordersPerSecond: most } });
    const ok = { ...deep, step: 10 };
    const said = (n: string, most: string, way: string) => ({
      levels: `All active actors together would send about ${n} orders a second: the most is ${most}. ${way}`,
    });
    const now = ordersASecond(roster(), factory);
    expect(of(ok, room(now + 500))).toEqual({});
    const text = grouped;
    expect(of(ok, room(now + 301))).toEqual(
      said(text(now + 500), text(now + 301), 'At most 150 levels fit'),
    );
    expect(of({ ...ok, levels: 150 }, room(now + 301))).toEqual({});
    expect(of(ok, room(now))).toEqual(
      said(text(now + 500), text(now), 'It sends 500: deactivate others first'),
    );
  });

  it('have the quoting of the chosen books only', () => {
    const c = withBooks(newDesk(['spot', 'option']), ['option']);
    expect([c.books, c.linear]).toEqual([['option'], null]);
    expect(withBooks(c, ['perpetual', 'spot'])).toMatchObject({
      books: ['spot', 'perpetual'],
      options: null,
    });
  });

  it('give a new market maker a half spread of its own', () => {
    expect(withFreeSpread(roster(), maker('spot')).halfSpread).toBe('0.00051');
    expect(withFreeSpread(roster(), maker('perpetual')).halfSpread).toBe('0.0005');
    expect(withFreeSpread(roster(), maker('perpetual', '0.0001')).halfSpread).toBe('0.00011');
  });
});

describe('what the market makers of the futures may hold', () => {
  const future = (limit: number, enabled = true) =>
    entry(`mm-fut-${String(limit)}`, { ...maker('future'), limit }, enabled);
  const desk = (limit: string, books = ['spot', 'future']) =>
    entry('mm-desk-1', withValue(newDesk(books), 'linear.limit', limit));
  const WHY = 'Under 250,000, pushing the price of a future to liquidate others can pay.';

  it('adds up in lots: of one of several books, its XYZ by 100', () => {
    // 10,000 are of the one each future always has.
    expect(inventoryOf([])).toBe(10_000);
    expect(inventoryOf([future(2000), future(50_000, false), entry('s', maker('spot'))])).toBe(
      12_000,
    );
    const past = future(2000);
    expect(inventoryOf([{ ...past, actor: { ...past.actor, pastLimit: 300_000 } }])).toBe(312_000);
    expect(inventoryOf([desk('1000'), future(500)])).toBe(110_500);
    expect(inventoryOf([desk('0.25')])).toBe(10_025);
    expect(inventoryOf([desk('1000', ['spot', 'option'])])).toBe(10_000);
    expect(inventoryOf([desk('1000', ['option'])])).toBe(10_000);
  });

  it('is said when it is low, of this run, of the next one or of both', () => {
    const start = 'The inventory limits on each future, with the lots past them, add up to';
    expect(lowInventory(250_000, 250_000)).toBeNull();
    expect(lowInventory(null, 250_000)).toBeNull();
    expect(lowInventory(249_999, 249_999)).toBe(`${start} 249,999 lots. ${WHY}`);
    expect(lowInventory(null, 12_000)).toBe(`${start} 12,000 lots from the next run. ${WHY}`);
    expect(lowInventory(12_000, 562_000)).toBe(`${start} 12,000 lots in this run. ${WHY}`);
    expect(lowInventory(562_000, 12_000)).toBe(`${start} 12,000 lots from the next run. ${WHY}`);
    expect(lowInventory(12_000, 13_000)).toBe(
      `${start} 12,000 lots in this run and 13,000 lots from the next. ${WHY}`,
    );
  });

  it('counts a change of the form in both runs, and only of one that quotes the futures', () => {
    const big = future(500_000);
    const live = { over: false, changes: 1, actors: [], waiting: [] };
    const at = roster([big], {
      live,
      running: { revision: '3', source: 'stored', actors: [big, future(7000)] },
    });
    expect(lowInventoryWith(at, big)).toBeNull();
    // Lowered, or taken to another book: the run under way has another maker too.
    for (const actor of [{ ...big.actor, limit: 1000 }, maker('spot')]) {
      const n = actor.limit === 1000 ? 1000 : 0;
      expect(lowInventoryWith(at, { ...big, actor })).toBe(
        lowInventory(17_000 + n, 10_000 + n, 'With these settings, the'),
      );
    }
    const few = roster([future(1000)]);
    expect(lowInventoryWith(few, entry('', maker('spot')))).toBeNull();
    expect(lowInventoryWith(few, { ...desk('1000'), id: '' })).toBe(
      lowInventory(null, 111_000, 'With these settings, the'),
    );
  });

  it('warns in the page and as it is typed, and does not stop the save', async () => {
    const toView = vi.fn();
    Element.prototype.scrollIntoView = toView;
    const big = entry('mm-fut-2', { ...maker('future'), limit: 500_000 });
    const all = [entry('mm-spot-2', maker('spot')), big, entry('retail-1', retail)];
    const it = page(roster(all, { running: { revision: '3', source: 'stored', actors: all } }));
    await screen.findByRole('button', { name: 'Add actor' });
    expect(screen.queryByText(/inventory limits on each future/)).toBeNull();
    await userEvent.click(screen.getByRole('button', { name: 'mm-fut-2.f1' }));
    const limit = screen.getByLabelText('Inventory limit');
    await userEvent.clear(limit);
    await userEvent.type(limit, '20000');
    screen.getByText(
      `With these settings, the inventory limits on each future, with the lots past them, add up to 30,000 lots from the next run. ${WHY}`,
    );
    await userEvent.click(screen.getByRole('button', { name: 'Save for next run' }));
    // The service's answer has the actors of the build in this run: 5,000 and the base.
    const low = `The inventory limits on each future, with the lots past them, add up to 15,000 lots in this run and 30,000 lots from the next. ${WHY}`;
    // Said where the page goes after the save too, and read out (N262).
    const said = await screen.findByText(`mm-fut-2 saved. ${low}`);
    expect(said.closest('[role="status"]')).not.toBeNull();
    // The focus is on its row again: the message comes into view by itself.
    expect(document.activeElement?.textContent).toBe('mm-fut-2.f1');
    expect(toView.mock.contexts).toEqual([said]);
    expect(it.sent[0]?.actors?.[1]?.actor.limit).toBe(20_000);
    screen.getByText(low);
    // Not with the save of one that has no part in it.
    await userEvent.click(screen.getByRole('button', { name: 'mm-spot-2' }));
    const levels = screen.getByLabelText('Levels a side');
    await userEvent.clear(levels);
    await userEvent.type(levels, '7');
    await userEvent.click(screen.getByRole('button', { name: 'Save for next run' }));
    await screen.findByText('mm-spot-2 saved.');
    expect(toView).toHaveBeenCalledTimes(1);
    screen.getByText(low);
  });

  it('is read out in the form once the typing rests (N262)', async () => {
    page();
    await screen.findByRole('button', { name: 'Add actor' });
    vi.useFakeTimers();
    try {
      fireEvent.click(screen.getByRole('button', { name: 'mm-fut-2.f1' }));
      const limit = screen.getByLabelText('Inventory limit');
      const form = within(limit.closest('form') as HTMLFormElement);
      const status = form.getByRole('status');
      const heard: string[] = [];
      for (const typed of ['2', '20', '200', '2000', '20000']) {
        fireEvent.change(limit, { target: { value: typed } });
        act(() => {
          vi.advanceTimersByTime(300);
        });
        heard.push(status.textContent);
      }
      expect(heard).toEqual(['', '', '', '', '']);
      act(() => {
        vi.advanceTimersByTime(1_000);
      });
      expect(status.textContent).toMatch(
        /^With these settings, .* 30,000 lots from the next run\./,
      );
      // The one on screen is the same, and is not read twice.
      expect(form.getByText(status.textContent, { selector: 'p' }).ariaHidden).toBe('true');
    } finally {
      vi.useRealTimers();
    }
  });

  it('is not said while the limit is wrong (N263)', async () => {
    const several = entry(
      'mm-desk-1',
      withValue(newDesk(['spot', 'future']), 'linear.limit', '100'),
    );
    const all = [several, entry('retail-1', retail)];
    page(roster(all, { running: { revision: '3', source: 'stored', actors: all } }));
    await screen.findByRole('button', { name: 'Add actor' });
    fireEvent.click(screen.getByRole('button', { name: 'mm-desk-1' }));
    const limit = screen.getByLabelText('Inventory limit a book');
    const low = () => screen.queryAllByText(/^With these settings/, { selector: 'p' }).length;
    expect(low()).toBe(1);
    fireEvent.change(limit, { target: { value: '1880' } });
    expect(limit.getAttribute('aria-invalid')).toBe('true');
    expect(low()).toBe(0);
    fireEvent.change(limit, { target: { value: '200' } });
    expect(low()).toBe(1);
  });
});

describe('the lines', () => {
  it('say what the next run changes', () => {
    const next = [
      entry('mm-spot-2', maker('spot', '0.0006')),
      entry('mm-fut-2', maker('future'), false),
      entry('mm-spot-3', maker('spot', '0.0009')),
      entry('retail-9', retail, false),
    ];
    const said = linesOf(actors, roster(next)).map((l) => [l.name, l.change]);
    expect(said).toEqual([
      ['mm-spot-1', null],
      ['mm-spot-2', 'Changed next run'],
      ['mm-fut-2.f1', 'Off next run'],
      ['mm-fut-2.f2', 'Off next run'],
      ['retail-1', 'Removed next run'],
      ['mm-spot-3', 'Starts next run'],
      ['retail-9', null],
    ]);
  });

  it('get names nobody has', () => {
    expect(freeNames(roster(), maker('spot'), 2)).toEqual(['mm-spot-3', 'mm-spot-4']);
    expect(freeNames(roster(), retail, 1)).toEqual(['retail-2']);
  });
});

describe('the page', () => {
  it('saves a parameter for the next run and says so', async () => {
    const it = page();
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Add actor' })).toBeDefined();
    });
    await userEvent.click(screen.getByRole('button', { name: 'mm-spot-2' }));
    const levels = screen.getByLabelText('Levels a side');
    await userEvent.clear(levels);
    await userEvent.type(levels, '500');
    await userEvent.click(screen.getByRole('button', { name: 'Save for next run' }));
    expect(it.sent).toEqual([]);
    expect(screen.getByText('From 1 to 250')).toBeDefined();
    expect(document.activeElement).toBe(levels);
    await userEvent.clear(levels);
    await userEvent.type(levels, '48');
    await userEvent.click(screen.getByRole('button', { name: 'Save for next run' }));
    await screen.findByText('mm-spot-2 saved.');
    expect(it.sent[0]?.revision).toBe('3');
    expect(it.sent[0]?.actors?.[0]?.actor).toEqual({ ...maker('spot'), levels: 48 });
    expect(row('mm-spot-2').getByText('Changed next run')).toBeDefined();
    expect(screen.getByText('1 change starts with the next run.')).toBeDefined();
  });

  it('saved from a form opened over another, leaves the focus on its own row (N264)', async () => {
    page(roster([entry('mm-spot-2', maker('spot')), entry('mm-fut-2', maker('future'))]));
    await userEvent.click(await screen.findByRole('button', { name: 'mm-fut-2.f1' }));
    await userEvent.click(screen.getByRole('button', { name: 'mm-spot-2' }));
    const levels = screen.getByLabelText('Levels a side');
    await userEvent.clear(levels);
    await userEvent.type(levels, '7');
    await userEvent.click(screen.getByRole('button', { name: 'Save for next run' }));
    await screen.findByText(/^mm-spot-2 saved/);
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'mm-spot-2' }));
  });

  it('leaves the actors every run has alone', async () => {
    page();
    await screen.findByRole('button', { name: 'Add actor' });
    expect(row('mm-spot-1').queryByRole('checkbox')).toBeNull();
    await userEvent.click(screen.getByRole('button', { name: 'mm-spot-1' }));
    expect(screen.getByText(/Every run has it/)).toBeDefined();
    expect(screen.queryByRole('button', { name: 'Save for next run' })).toBeNull();
  });

  it('turns off the market makers of every future together', async () => {
    const it = page();
    await screen.findByRole('button', { name: 'Add actor' });
    await userEvent.click(row('mm-fut-2.f1').getByRole('checkbox'));
    expect(row('mm-fut-2.f2').getByRole<HTMLInputElement>('checkbox').checked).toBe(true);
    await userEvent.click(screen.getByRole('button', { name: 'Deactivate' }));
    const said = await screen.findByText(
      /^mm-fut-2 off from the next run\. The inventory limits on each future, with the lots past them, add up to /,
    );
    // The button is gone: the focus is on what it did.
    expect(document.activeElement).toBe(said);
    expect(it.sent[0]?.actors?.map((e) => e.enabled)).toEqual([true, false, true]);
  });

  it('adds several retail traders at once', async () => {
    const it = page();
    await screen.findByRole('button', { name: 'Add actor' });
    await userEvent.click(screen.getByRole('tab', { name: /Retail/ }));
    await userEvent.click(screen.getByRole('button', { name: 'Add actor' }));
    const many = screen.getByLabelText(/How many/);
    await userEvent.clear(many);
    await userEvent.type(many, '3');
    await userEvent.click(screen.getByRole('button', { name: 'Add for next run' }));
    await screen.findByText('3 actors added.');
    expect(it.sent[0]?.actors?.slice(3)).toEqual(
      ['retail-2', 'retail-3', 'retail-4'].map((n) => entry(n, retail)),
    );
    expect(row('retail-4').getByText('Pending')).toBeDefined();
    expect(row('retail-4').getByText('Starts next run')).toBeDefined();
    // The tab and the filter count the same ones.
    expect(screen.getByRole('tab', { name: /Retail/ }).textContent).toBe('Retail4');
    expect(screen.getByRole('button', { name: 'All 4' })).toBeDefined();
  });

  it('takes back that an actor was removed', async () => {
    const it = page(roster(factory.slice(1)));
    await screen.findByRole('button', { name: 'Add actor' });
    expect(row('mm-spot-2').getByText('Removed next run')).toBeDefined();
    await userEvent.click(screen.getByRole('button', { name: 'Keep it: mm-spot-2' }));
    await screen.findByText('mm-spot-2 stays.');
    expect(it.sent[0]?.actors?.map((e) => e.id)).toEqual(['mm-fut-2', 'retail-1', 'mm-spot-2']);
    expect(screen.queryByRole('button', { name: 'Keep it: mm-spot-2' })).toBeNull();
  });

  it('asks before it removes, and says why it was not saved', async () => {
    const it = page();
    await screen.findByRole('button', { name: 'Add actor' });
    await userEvent.click(row('mm-spot-2').getByRole('checkbox'));
    await userEvent.click(screen.getByRole('button', { name: 'Remove…' }));
    expect(it.sent).toEqual([]);
    it.refuse = 400;
    const dialog = within(screen.getByRole('dialog', { name: 'Remove mm-spot-2?' }));
    await userEvent.click(dialog.getByRole('button', { name: 'Remove' }));
    await screen.findByText('Not saved. Two makers of one book.');
    expect(it.sent[0]?.actors?.map((e) => e.id)).toEqual(['mm-fut-2', 'retail-1']);
  });

  const removing = async (names: readonly string[]) => {
    await screen.findByRole('button', { name: 'Add actor' });
    for (const n of names) await userEvent.click(row(n).getByRole('checkbox'));
    await userEvent.click(screen.getByRole('button', { name: 'Remove…' }));
    return screen.getByRole('dialog').querySelector('p')?.textContent;
  };
  const pending = [
    ...factory,
    entry('mm-spot-3', maker('spot', '0.0009')),
    entry('mm-spot-4', maker('spot', '0.0008'), false),
  ];

  it('says of an actor that has not started that no run will have it', async () => {
    page(roster(pending));
    expect(await removing(['mm-spot-3'])).toBe('It has not started: no run will have it.');
  });

  it('says it of several, and of some among others', async () => {
    page(roster(pending));
    expect(await removing(['mm-spot-3', 'mm-spot-4'])).toBe(
      'They have not started: no run will have them.',
    );
    await userEvent.click(
      within(screen.getByRole('dialog')).getByRole('button', { name: 'Cancel' }),
    );
    expect(await removing(['mm-spot-2'])).toBe(
      'This run keeps 1 of them until it ends; no later run has it. The other 2 have not started: no run will have them. To stop them for a while, deactivate instead.',
    );
  });

  it('says when a change of an actor that is off takes effect', async () => {
    page(roster(pending));
    await screen.findByRole('button', { name: 'Add actor' });
    await userEvent.click(screen.getByRole('button', { name: 'mm-spot-4' }));
    screen.getByText('It is off: changes are saved, and it starts when you activate it.');
    expect(screen.queryByText(/The next run starts with it/)).toBeNull();
    await userEvent.click(screen.getByRole('button', { name: 'mm-spot-3' }));
    screen.getByText(/The next run starts with it/);
  });

  it('tells of a retail trader the lot of an option, and that its rate is an average', async () => {
    page();
    await screen.findByRole('button', { name: 'Add actor' });
    await userEvent.click(screen.getByRole('button', { name: 'mm-spot-2' }));
    expect(screen.queryByText(/on an option/)).toBeNull();
    expect(screen.queryByText(/is an average/)).toBeNull();
    await userEvent.click(screen.getByRole('tab', { name: /Retail/ }));
    await userEvent.click(screen.getByRole('button', { name: 'retail-1' }));
    screen.getByText(/0\.1 XYZ on an option/);
    screen.getByText(/The time between orders is an average/);
  });

  it('asks for the edge of a package, not of one XYZ', () => {
    for (const type of ['parity', 'relation'] as const)
      expect(FIELDS[type].find((f) => f.key === 'tau')).toMatchObject({
        label: 'Least edge per package',
        unit: 'USDC',
      });
  });

  it('counts the actors of the factory settings as the tabs do', async () => {
    page(roster(factory.slice(1)));
    await userEvent.click(await screen.findByRole('button', { name: 'Factory settings…' }));
    const dialog = within(screen.getByRole('dialog'));
    // The one every run has and five of the futures, then the one of spot too.
    expect(dialog.getByText('Market makers').parentElement?.textContent).toBe('Market makers6 → 7');
  });

  it('reads the actors again when another administrator was faster', async () => {
    const it = page();
    await screen.findByRole('button', { name: 'Add actor' });
    it.refuse = 409;
    await userEvent.click(row('mm-spot-2').getByRole('checkbox'));
    await userEvent.click(screen.getByRole('button', { name: 'Deactivate' }));
    await screen.findByText(/Another administrator changed the actors/);
  });

  const typeLevels = async (text: string) => {
    await screen.findByRole('button', { name: 'Add actor' });
    await userEvent.click(screen.getByRole('button', { name: 'mm-spot-2' }));
    const levels = screen.getByLabelText<HTMLInputElement>('Levels a side');
    await userEvent.clear(levels);
    await userEvent.type(levels, text);
    return levels;
  };

  it('keeps what was typed, over what another administrator saved', async () => {
    const it = page();
    const levels = await typeLevels('49');
    it.refuse = 409;
    const theirs = { ...maker('spot'), size: 7 };
    it.at = roster([entry('mm-spot-2', theirs), ...factory.slice(1)]);
    await userEvent.click(screen.getByRole('button', { name: 'Save for next run' }));
    await screen.findByText(/Not saved. Another administrator changed the actors/);
    expect(levels.isConnected).toBe(true);
    expect(levels.value).toBe('49');
    it.refuse = 0;
    await userEvent.click(screen.getByRole('button', { name: 'Save for next run' }));
    await screen.findByText('mm-spot-2 saved.');
    expect(it.sent[1]?.revision).toBe('9');
    expect(it.sent[1]?.actors?.[0]?.actor).toEqual({ ...theirs, levels: 49 });
  });

  it('keeps what was typed when the run changes', async () => {
    const it = page();
    const levels = await typeLevels('77');
    it.then(null);
    screen.getByText(/between two runs/);
    it.then({ runId: 'r-2', actors });
    await waitFor(() => {
      expect(screen.queryByText(/between two runs/)).toBeNull();
    });
    expect(levels.isConnected).toBe(true);
    expect(levels.value).toBe('77');
  });

  it('keeps what is not saved of an actor while another, or another section, is open', async () => {
    const it = page();
    await typeLevels('48');
    expect(row('mm-spot-2').getByText('Unsaved changes')).toBeDefined();
    const levels = () => screen.getByLabelText<HTMLInputElement>(/^Levels a side/).value;
    await userEvent.click(screen.getByRole('button', { name: 'mm-fut-2.f1' }));
    expect(levels()).toBe('10');
    await userEvent.click(screen.getByRole('button', { name: 'mm-spot-2' }));
    expect(levels()).toBe('48');
    it.away();
    await screen.findByRole('button', { name: 'Add actor' });
    expect(row('mm-spot-2').getByText('Unsaved changes')).toBeDefined();
    await userEvent.click(screen.getByRole('button', { name: 'mm-spot-2' }));
    expect(levels()).toBe('48');
    await userEvent.click(screen.getByRole('button', { name: 'Save for next run' }));
    await screen.findByText('mm-spot-2 saved.');
    expect(it.sent[0]?.actors?.[0]?.actor.levels).toBe(48);
    expect(screen.queryByText('Unsaved changes')).toBeNull();
  });

  it('forgets what is not saved when it is cancelled', async () => {
    page();
    await typeLevels('48');
    await userEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(screen.queryByText('Unsaved changes')).toBeNull();
    await userEvent.click(screen.getByRole('button', { name: 'mm-spot-2' }));
    expect(screen.getByLabelText<HTMLInputElement>('Levels a side').value).toBe('10');
  });

  it('adds a market maker on the book on screen, or on another', async () => {
    const it = page();
    await screen.findByRole('button', { name: 'Add actor' });
    await userEvent.click(screen.getByRole('button', { name: /^Futures/ }));
    await userEvent.click(screen.getByRole('button', { name: 'Add actor' }));
    const book = screen.getByRole<HTMLSelectElement>('combobox', { name: 'Book' });
    expect(book.value).toBe('future');
    await userEvent.selectOptions(book, 'perpetual');
    expect(book.value).toBe('perpetual');
    await userEvent.click(screen.getByRole('button', { name: 'Add for next run' }));
    await screen.findByText('mm-perp-2 added.');
    expect(it.sent[0]?.actors?.[3]?.actor.book).toBe('perpetual');
  });

  const bookList = () => screen.getByRole<HTMLSelectElement>('combobox', { name: 'Book' });
  const ticked = () =>
    ['XYZ spot', 'Every future', 'XYZ-PERP', 'Options'].filter(
      (n) => screen.getByRole<HTMLInputElement>('checkbox', { name: n }).checked,
    );

  it('makes a market maker of options from its list of books, and goes back', async () => {
    const it = page();
    await userEvent.click(await screen.findByRole('button', { name: 'Add actor' }));
    expect(
      within(bookList())
        .getAllByRole('option')
        .map((o) => o.textContent),
    ).toEqual(['XYZ spot', 'XYZ-PERP', 'Every future', 'Options', 'Several books']);
    await userEvent.clear(screen.getByLabelText('Name'));
    await userEvent.type(screen.getByLabelText('Name'), 'smile');
    await userEvent.selectOptions(bookList(), 'option');
    expect(ticked()).toEqual(['Options']);
    expect(screen.getByRole<HTMLSelectElement>('combobox', { name: 'Type' }).value).toBe('maker');
    expect(screen.getByRole('combobox', { name: 'Type' }).textContent).not.toMatch(/several/);
    expect(bookList().value).toBe('option');
    expect(screen.queryByLabelText('Levels a side')).toBeNull();
    // Back to one book, and again: the name stays.
    await userEvent.selectOptions(bookList(), 'perpetual');
    expect(screen.getByRole<HTMLSelectElement>('combobox', { name: 'Type' }).value).toBe('maker');
    expect(bookList().value).toBe('perpetual');
    expect(screen.getByLabelText<HTMLInputElement>('Name').value).toBe('smile');
    await userEvent.selectOptions(bookList(), 'option');
    await userEvent.selectOptions(screen.getByLabelText('Hedges in'), 'none');
    expect(screen.queryByLabelText('Hedges past a delta of')).toBeNull();
    await userEvent.click(screen.getByRole('button', { name: 'Add for next run' }));
    await screen.findByText('smile added.');
    const sent = it.sent[0]?.actors?.at(-1);
    expect(sent?.name).toBe('smile');
    expect(sent?.actor).toMatchObject({
      type: 'desk',
      books: ['option'],
      linear: null,
      hedge: { book: 'none' },
    });
    expect(row('smile').getByText('Options')).toBeDefined();
  });

  it('makes one of several books, and asks for at least one', async () => {
    const it = page();
    await userEvent.click(await screen.findByRole('button', { name: 'Add actor' }));
    await userEvent.selectOptions(bookList(), 'several');
    expect(ticked()).toEqual(['XYZ spot', 'Every future', 'Options']);
    for (const n of ticked()) await userEvent.click(screen.getByRole('checkbox', { name: n }));
    await userEvent.click(screen.getByRole('button', { name: 'Add for next run' }));
    expect(it.sent).toEqual([]);
    screen.getByText('Choose at least one');
    await userEvent.click(screen.getByRole('checkbox', { name: 'XYZ-PERP' }));
    await userEvent.click(screen.getByRole('checkbox', { name: 'Options' }));
    const size = screen.getByLabelText('Size of a level');
    await userEvent.clear(size);
    await userEvent.type(size, '2');
    await userEvent.click(screen.getByRole('button', { name: 'Add for next run' }));
    await screen.findByText('mm-desk-1 added.');
    const sent = it.sent[0]?.actors?.at(-1)?.actor;
    expect(sent?.books).toEqual(['perpetual', 'option']);
    expect(sent?.linear).toMatchObject({ size: '2', levels: 5 });
    expect(sent?.options).toMatchObject({ halfSpread: '0.015' });
    expect(row('mm-desk-1').getByText('Perp, Options')).toBeDefined();
    expect(row('mm-desk-1').getByText('Market maker')).toBeDefined();
  });

  it('starts from the options when their filter is on', async () => {
    page();
    await screen.findByRole('button', { name: 'Add actor' });
    await userEvent.click(screen.getByRole('button', { name: /^Options/ }));
    await userEvent.click(screen.getByRole('button', { name: 'Add actor' }));
    expect(ticked()).toEqual(['Options']);
    expect(screen.getByLabelText<HTMLInputElement>('Name').value).toBe('mm-options-2');
    // What the skew moves, and which way.
    expect(
      document.getElementById(
        screen
          .getByLabelText('Skew at the limits')
          .getAttribute('aria-describedby')
          ?.split(' ')[1] ?? '',
      )?.textContent,
    ).toMatch(/^Lowers both quotes when long, raises them when short/);
  });

  it('forgets how many when the type has one at a time, and keeps a typed name', async () => {
    const it = page();
    await screen.findByRole('button', { name: 'Add actor' });
    await userEvent.click(screen.getByRole('tab', { name: /Retail/ }));
    await userEvent.click(screen.getByRole('button', { name: 'Add actor' }));
    await userEvent.type(screen.getByLabelText(/How many/), '0');
    await userEvent.selectOptions(screen.getByRole('combobox', { name: 'Type' }), 'maker');
    await userEvent.clear(screen.getByLabelText('Name'));
    await userEvent.type(screen.getByLabelText('Name'), 'deep');
    await userEvent.selectOptions(screen.getByRole('combobox', { name: 'Book' }), 'perpetual');
    await userEvent.click(screen.getByRole('button', { name: 'Add for next run' }));
    await screen.findByText('deep added.');
    expect(it.sent[0]?.actors).toHaveLength(4);
    // The page goes to it.
    expect(row('deep').getByText('Starts next run')).toBeDefined();
  });

  it('goes back to the factory actors, and says when the saved ones are not in use', async () => {
    // The saved ones did not read: the page has the factory ones already.
    const it = page(
      roster(factory, {
        source: 'factory',
        problem: { reason: 'the file of the saved actors is damaged', file: true },
      }),
    );
    await screen.findByText(
      'The file of the saved actors is damaged. This run has the factory ones, and so will the next ones. Save a change to the actors below, or go back to factory settings.',
    );
    await userEvent.click(screen.getByRole('button', { name: 'Factory settings…' }));
    const dialog = within(screen.getByRole('dialog'));
    await userEvent.click(dialog.getByRole('button', { name: 'Return to factory settings' }));
    await screen.findByText('Factory settings from the next run on.');
    expect(it.sent).toEqual([{ revision: '3', actors: null }]);
    expect(screen.queryByRole('button', { name: 'Factory settings…' })).toBeNull();
  });

  it('says that no run uses the saved actors, how much to cut and when it is enough (N236)', async () => {
    // 100 orders a second each, and 1,420 of the base.
    const fast = (n: number) =>
      entry(`mm-spot-${String(n)}`, withValue(maker('spot', `0.000${String(n)}`), 'levels', 50));
    const saved = [fast(2), fast(3), fast(4), entry('mm-fut-2', maker('future'), false)];
    const it = page(
      roster(saved, {
        problem: { reason: 'all active actors together would send about 1,720 orders a second' },
        limits: { ordersPerSecond: 1550 },
        ordersPerSecond: { all: 1720, base: 1420 },
      }),
    );
    const alert = await screen.findByRole('alert');
    expect(alert.textContent).toBe(
      'No run will use the saved actors until this is fixed: this one has the factory ones. The saved ones would send about 1,720 orders a second and the most is 1,550: 170 too many. One alone is not enough: select several and deactivate them together, or go back to factory settings.',
    );
    expect(screen.queryByText(/next run/)).toBeNull();
    expect(row('mm-spot-2').getByText('Changed once fixed')).toBeDefined();
    expect(row('mm-fut-2.f1').getByText('Off once fixed')).toBeDefined();
    expect(row('mm-spot-3').getByText('Starts once fixed')).toBeDefined();
    // One the saved actors lack stays for longer than this run.
    await userEvent.click(screen.getByRole('tab', { name: /Retail/ }));
    await userEvent.click(screen.getByRole('button', { name: 'retail-1' }));
    expect(screen.getByText('Removed: it stays until a run uses the saved actors.')).toBeDefined();
    await userEvent.click(screen.getByRole('tab', { name: /Market makers/ }));
    await userEvent.click(row('mm-spot-2').getByRole('checkbox'));
    expect(screen.getByText('1 selected: 100 of the 170 orders a second to cut')).toBeDefined();
    await userEvent.click(row('mm-spot-3').getByRole('checkbox'));
    expect(screen.getByText('2 selected: enough to cut')).toBeDefined();
    await userEvent.click(screen.getByRole('button', { name: 'Deactivate' }));
    // Saved: the problem is over before the next run starts.
    await screen.findByText(
      '2 actors off from the next run. The next run starts with the saved actors.',
    );
    expect(it.sent).toHaveLength(1);
    expect(screen.queryByRole('alert')).toBeNull();
    expect(screen.getByText(/changes start with the next run/)).toBeDefined();
    expect(row('mm-spot-2').getByText('Off next run')).toBeDefined();
  });

  it('gives the way out by what is wrong with the saved actors', () => {
    const fast = (id: string, of: Config, gapNs = 50_000_000) =>
      entry(id, withValue(of, 'meanGapNs', gapNs));
    const over = (list: readonly Entry[], all: number) =>
      problemText(
        roster(list, {
          problem: { reason: 'too many' },
          limits: { ordersPerSecond: 1500 },
          ordersPerSecond: { all, base: 1420 },
        }),
        { reason: 'too many' },
      )[0];
    // 100 orders a second of the trader, and of a ladder.
    const trader = fast('retail-1', retail);
    const ladder = entry('mm-spot-2', withValue(maker('spot'), 'levels', 50));
    expect(over([trader], 1520)).toMatch(/: 20 too many\. Deactivate or change one that sends/);
    expect(over([trader], 1600)).toContain('Deactivate or change one that sends that many');
    expect(over([trader, fast('retail-2', retail)], 1620)).toContain('One alone is not enough');
    expect(over([trader, ladder], 1620)).toMatch(
      /No family of actors sends that many: go back to factory settings\.$/,
    );
    const problem = { reason: 'two makers of one book' };
    expect(problemText(roster([trader], { problem }), problem)[0]).toMatch(
      /until this is fixed: .+ ones\. Two makers of one book\. Change the actors, or go back/,
    );
  });

  it('gives the reason of the actor at fault, also when all send too many (N239)', async () => {
    const actor = { id: 'value-1', name: 'value-1', running: null };
    const reason = 'the time between orders: from 50 ms to one day';
    page(
      roster([...factory, entry('value-1', { type: 'value', meanGapNs: 1 })], {
        problem: { reason, actor },
        ordersPerSecond: { all: 5_000_003_570, base: 1420 },
      }),
    );
    expect((await screen.findByRole('alert')).textContent).toBe(
      'No run will use the saved actors until this is fixed: this one has the factory ones. The problem is in value-1. The time between orders: from 50 ms to one day. Change or remove it, or go back to factory settings.',
    );
    // Nor does the selection count what to cut.
    await userEvent.click(row('mm-spot-2').getByRole('checkbox'));
    expect(screen.getByText('1 selected')).toBeDefined();
  });

  it('names the actor at fault as saved and as in this run, and opens it (N237)', async () => {
    const saved = [{ ...entry('mm-spot-2', maker('spot')), name: 'qa-spot-dos' }];
    const actor = { id: 'mm-spot-2', name: 'qa-spot-dos', running: 'mm-spot-2' };
    page(roster(saved, { problem: { reason: 'the ladder: too deep', actor } }));
    const alert = await screen.findByRole('alert');
    expect(alert.textContent).toMatch(
      /The problem is in qa-spot-dos, mm-spot-2 in this run\. The ladder: too deep\. Change or remove it, or go back to factory settings\.$/,
    );
    // One sentence: the notice is a flex box, which would part it in columns.
    expect(alert.childNodes).toHaveLength(1);
    // From another family, with a book chosen in its own.
    await userEvent.click(screen.getByRole('button', { name: /^Perp/ }));
    await userEvent.click(screen.getByRole('tab', { name: /Retail/ }));
    const link = within(alert).getByRole('button', { name: 'qa-spot-dos' });
    await userEvent.click(link);
    expect(screen.getByRole('heading', { name: 'mm-spot-2' })).toBeDefined();
    expect(screen.getByDisplayValue('qa-spot-dos')).toBeDefined();
    await userEvent.click(screen.getByRole('button', { name: 'Close' }));
    expect(document.activeElement).toBe(link);
    // On its own family too, with the filter of another book.
    await userEvent.click(screen.getByRole('button', { name: /^Perp/ }));
    await userEvent.click(link);
    expect(screen.getByRole('heading', { name: 'mm-spot-2' })).toBeDefined();
  });

  it('brings what has the focus out from under the bar of the selection', async () => {
    page();
    const [box] = await screen.findAllByRole('checkbox', { name: /^Select (?!every)/ });
    if (box === undefined) throw new Error('no actor to select');
    const seen = vi.fn();
    box.scrollIntoView = seen;
    const at = vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (
      this: Element,
    ) {
      return this === box ? new DOMRect(0, 860, 14, 14) : new DOMRect(0, 843, 900, 57);
    });
    await userEvent.setup().click(box);
    at.mockRestore();
    screen.getByRole('group', { name: 'Selected actors' });
    expect(seen).toHaveBeenCalledWith({ block: 'nearest' });
  });
});
