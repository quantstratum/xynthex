// @vitest-environment jsdom
// The actors of the next runs (ADR 0033 section 3), changed in the panel.
import { cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { Drafts } from '../src/admin/ActorForm';
import { Actors } from '../src/admin/Actors';
import {
  conflictsOf,
  FIELDS,
  freeNames,
  linesOf,
  parse,
  shownOf,
  withFreeSpread,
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
    expect(parse(levels, '129')).toEqual({ problem: 'From 1 to 128' });
    expect(parse(levels, 'x')).toEqual({ problem: 'From 1 to 128' });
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
      limit: 'At least one whole side: 1,000 lots',
    });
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

  it('give a new market maker a half spread of its own', () => {
    expect(withFreeSpread(roster(), maker('spot')).halfSpread).toBe('0.00051');
    expect(withFreeSpread(roster(), maker('perpetual')).halfSpread).toBe('0.0005');
    expect(withFreeSpread(roster(), maker('perpetual', '0.0001')).halfSpread).toBe('0.00011');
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
    expect(screen.getByText('From 1 to 128')).toBeDefined();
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
    const said = await screen.findByText('mm-fut-2 off from the next run.');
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
    await userEvent.click(screen.getByRole('button', { name: 'Keep mm-spot-2' }));
    await screen.findByText('mm-spot-2 stays.');
    expect(it.sent[0]?.actors?.map((e) => e.id)).toEqual(['mm-fut-2', 'retail-1', 'mm-spot-2']);
    expect(screen.queryByRole('button', { name: 'Keep mm-spot-2' })).toBeNull();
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
    const it = page(roster(factory, { problem: 'it is damaged' }));
    await screen.findByText(/this run has the factory ones \(it is damaged\)/);
    await userEvent.click(screen.getByRole('button', { name: 'Factory settings…' }));
    const dialog = within(screen.getByRole('dialog'));
    await userEvent.click(dialog.getByRole('button', { name: 'Return to factory settings' }));
    await screen.findByText('Factory settings from the next run on.');
    expect(it.sent).toEqual([{ revision: '3', actors: null }]);
    expect(screen.queryByRole('button', { name: 'Factory settings…' })).toBeNull();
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
