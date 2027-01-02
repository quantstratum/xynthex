// @vitest-environment jsdom
// Changes of the actors in the run under way (ADR 0033 sections 4 and 5).
import { cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { Drafts } from '../src/admin/ActorForm';
import { Actors } from '../src/admin/Actors';
import {
  takenText,
  unlike,
  type Changes,
  type Config,
  type Entry,
  type Roster,
  type Standing,
} from '../src/admin/roster';
import type { Actor, Live } from '../src/admin/venue';

const maker = (levels = 10): Config => ({
  type: 'maker',
  book: 'spot',
  levels,
  step: 2,
  size: 100,
  sizeStep: 0,
  halfSpread: '0.0005',
  skew: '0.0005',
  limit: 50_000,
  requoteMove: '0',
  refillNs: 5_000_000,
  fairWeight: '0',
  pastLimit: 0,
});
const entry = (id: string, actor = maker(), enabled = true): Entry => ({
  id,
  name: id,
  enabled,
  actor,
});
const one = entry('mm-spot-2');
const changes = (more: Partial<Changes> = {}): Changes => ({
  over: false,
  changes: 0,
  actors: [],
  waiting: [],
  ...more,
});
const roster = (more: Partial<Roster> = {}): Roster => ({
  revision: '3',
  source: 'stored',
  actors: [one],
  factory: [one],
  running: { revision: '3', source: 'stored', actors: [one] },
  live: changes(),
  problem: null,
  limits: { ordersPerSecond: 7300 },
  ordersPerSecond: { all: 1590, base: 1420 },
  ...more,
});
const closing: Standing = {
  id: 'mm-spot-2',
  name: 'mm-spot-2',
  state: 'closing',
  left: '1.5',
  of: '3',
  atOnce: false,
};
const actor: Actor = {
  id: 10_001,
  name: 'mm-spot-2',
  family: 'marketMaker',
  kind: 'Linear',
  book: 'XYZ spot',
  params: [],
  entry: 'mm-spot-2',
};
const live: Live = {
  reading: {
    now: {
      run: { runId: 'r-1', phase: 'live' },
      venue: { runId: 'r-1', actors: [actor] },
      users: [],
    },
    before: null,
    at: 0,
  },
  failed: null,
  retry: () => undefined,
};

function Kept({
  at,
  runId,
  actors = [actor],
}: {
  at: number;
  runId: string;
  actors?: readonly Actor[];
}) {
  const [drafts, setDrafts] = useState<Drafts>(new Map());
  const now = {
    run: { runId, phase: 'live' as const },
    venue: { runId, actors },
    users: [],
  };
  const reading = live.reading === null ? null : { ...live.reading, now, at };
  return (
    <main>
      <Actors
        live={{ ...live, reading }}
        drafts={drafts}
        onDrafts={setDrafts}
        onError={() => false}
      />
    </main>
  );
}

/** The page over a service that answers a change with `after`. */
function page(first: Roster, after: Roster = first) {
  const sent: { path: string; body: unknown }[] = [];
  const service = { at: first };
  vi.stubGlobal(
    'fetch',
    vi.fn((url: string, init?: RequestInit) => {
      if (typeof init?.body === 'string') {
        sent.push({ path: url, body: JSON.parse(init.body) });
        service.at = after;
      }
      return Promise.resolve(new Response(JSON.stringify(service.at)));
    }),
  );
  const shown = render(<Kept at={0} runId="r-1" />);
  return {
    sent,
    service,
    read: (at: number, runId = 'r-1') => {
      shown.rerender(<Kept at={at} runId={runId} />);
    },
  };
}
const click = (name: string) => userEvent.click(screen.getByRole('button', { name }));
const inDialog = (name: string) =>
  userEvent.click(within(screen.getByRole('dialog')).getByRole('button', { name }));

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('the run under way', () => {
  it('takes a change of the parameters, beside saving it for the next one', async () => {
    const now = [entry('mm-spot-2', maker(12))];
    const it = page(
      roster(),
      roster({
        revision: '4',
        actors: now,
        running: { revision: '3', source: 'stored', actors: now },
        live: changes({ changes: 1, actors: [{ ...closing, state: 'changing', left: '0' }] }),
      }),
    );
    await screen.findByRole('button', { name: 'Add actor' });
    await click('mm-spot-2');
    const levels = screen.getByLabelText(/Levels a side/);
    await userEvent.clear(levels);
    await userEvent.type(levels, '12');
    screen.getByRole('button', { name: 'Save for next run' });
    await click('Apply now');
    await screen.findByText('mm-spot-2: changed in this run, and saved for the next ones.');
    expect(it.sent).toEqual([
      { path: '/auth/admin/roster', body: { revision: '3', actors: now, now: ['mm-spot-2'] } },
    ]);
    screen.getByText('Changing');
    screen.getByText(
      'This run was changed while live: it cannot be repeated from its settings or kept as a reference run.',
    );
    expect(screen.queryByText('Changed next run')).toBeNull();
  });

  it('says why a change waits for the next one', async () => {
    const reason = 'this run has no account left for another actor of its type';
    page(
      roster(),
      roster({
        revision: '4',
        actors: [entry('mm-spot-2', maker(12))],
        live: changes({ waiting: [{ id: 'mm-spot-2', name: 'mm-spot-2', reason }] }),
      }),
    );
    await screen.findByRole('button', { name: 'Add actor' });
    await click('mm-spot-2');
    const levels = screen.getByLabelText(/Levels a side/);
    await userEvent.clear(levels);
    await userEvent.type(levels, '12');
    await click('Apply now');
    await screen.findByText(/^mm-spot-2 waits for the next run\. This run has no account left/);
    await click('mm-spot-2');
    screen.getByText(/^This change waits for the next run\. This run has no account left/);
    // It can be asked for again as it was saved.
    expect(screen.getByRole('button', { name: 'Apply now' }).getAttribute('aria-disabled')).toBe(
      'false',
    );
  });

  it('asks when to remove, shows what is left and closes it at once', async () => {
    const gone = { actors: [], running: { revision: '3', source: 'stored', actors: [] } as const };
    const it = page(
      roster(),
      roster({ revision: '4', ...gone, live: changes({ changes: 1, actors: [closing] }) }),
    );
    await screen.findByRole('button', { name: 'Add actor' });
    await userEvent.click(screen.getByRole('checkbox', { name: 'Select mm-spot-2' }));
    await click('Remove…');
    const asks = within(screen.getByRole('dialog', { name: 'Remove mm-spot-2?' }));
    asks.getByRole('button', { name: 'From next run' });
    asks.getByText('From next run: this run keeps it until it ends.');
    asks.getByText(
      'Now: its orders are cancelled and its position closes in the market, in parts. How long it takes depends on its size and on the orders in the book.',
    );
    await inDialog('Remove now');
    await screen.findByText('Closing');
    screen.getByText('1.50 XYZ left');
    // Nothing of it waits for the next run.
    expect(screen.queryByText(/with the next run/)).toBeNull();
    expect(screen.queryByRole('button', { name: 'Keep it: mm-spot-2' })).toBeNull();
    // Read again with each reading while it closes.
    it.service.at = roster({
      revision: '4',
      ...gone,
      live: changes({ changes: 1, actors: [{ ...closing, left: '0.9' }] }),
    });
    it.read(2000);
    await screen.findByText('0.90 XYZ left');
    await click('mm-spot-2');
    await click('Close now…');
    expect(it.sent).toHaveLength(1);
    screen.getByRole('dialog', { name: 'Close the rest of mm-spot-2 now?' });
    await inDialog('Close now');
    await screen.findByText('mm-spot-2: closing the rest with market orders.');
    expect(it.sent).toEqual([
      { path: '/auth/admin/roster', body: { revision: '3', actors: [], now: ['mm-spot-2'] } },
      { path: '/auth/admin/roster/close', body: { revision: '4', actor: 'mm-spot-2' } },
    ]);
  });

  it('says of one that was stopped in this run that it was, alone and among others', async () => {
    const entries = ['mm-spot-2', 'runs', 'off-1', 'off-2', 'new-1', 'new-2'].map((id) =>
      entry(id, maker(), !id.startsWith('off')),
    );
    const stopped = (id: string): Standing => ({ ...closing, id, name: id, state: 'off' });
    page(
      roster({
        actors: entries,
        running: { revision: '3', source: 'stored', actors: entries.slice(0, 4) },
        live: changes({ actors: [stopped('off-1'), stopped('off-2')] }),
      }),
    );
    await screen.findByRole('button', { name: 'Add actor' });
    const removing = async (...names: string[]) => {
      const pick = async () => {
        for (const n of names)
          await userEvent.click(screen.getByRole('checkbox', { name: `Select ${n}` }));
      };
      await pick();
      await click('Remove…');
      const said = screen.getByRole('dialog').querySelector('p')?.textContent;
      await inDialog('Cancel');
      await pick();
      return said;
    };
    expect(await removing('off-1')).toBe(
      'It was stopped in this run, and no later run will have it.',
    );
    expect(await removing('off-1', 'off-2')).toBe(
      'They were stopped in this run, and no later run will have them.',
    );
    expect(await removing('off-1', 'new-1')).toBe(
      '1 of them was stopped in this run, and no later run will have it. The other one has not started: no run will have it.',
    );
    expect(await removing('mm-spot-2', 'off-1', 'off-2', 'new-1', 'new-2')).toBe(
      'From next run: this run keeps 1 of them until it ends. 2 of them were stopped in this run, and no later run will have them. No run will have the other 2.',
    );
    expect(await removing('mm-spot-2', 'off-1')).toBe(
      'From next run: this run keeps 1 of them until it ends. 1 of them was stopped in this run, and no later run will have it.',
    );
  });

  it('gives the focus back to the button where a click takes none (N261)', async () => {
    page(
      roster({
        source: 'stored',
        live: changes({ changes: 1, actors: [closing] }),
      }),
    );
    await screen.findByRole('button', { name: 'Add actor' });
    fireEvent.click(screen.getByRole('checkbox', { name: 'Select mm-spot-2' }));
    const open = async (name: string) => {
      (document.activeElement as HTMLElement).blur();
      // As WebKit: the click leaves the focus on the page.
      fireEvent.click(screen.getByRole('button', { name }));
      await userEvent.keyboard('{Escape}');
      expect(screen.queryByRole('dialog')).toBeNull();
      return document.activeElement?.textContent;
    };
    for (const name of ['Factory settings…', 'Deactivate…', 'Remove…', 'Add actor', 'Duplicate…'])
      expect(await open(name)).toBe(name);
    // The button of the drawer goes with it: to its row.
    (document.activeElement as HTMLElement).blur();
    fireEvent.click(screen.getByRole('button', { name: 'mm-spot-2' }));
    expect(await open('Close now…')).toBe('mm-spot-2');
  });

  it('asks when to deactivate', async () => {
    const it = page(roster());
    await screen.findByRole('button', { name: 'Add actor' });
    await userEvent.click(screen.getByRole('checkbox', { name: 'Select mm-spot-2' }));
    await click('Deactivate…');
    expect(it.sent).toEqual([]);
    await inDialog('From next run');
    await screen.findByText('mm-spot-2 off from the next run.');
    expect(it.sent[0]?.body).toEqual({
      revision: '3',
      actors: [entry('mm-spot-2', maker(), false)],
    });
  });

  it('stops one that was saved off for the next run', async () => {
    const off = [entry('mm-spot-2', maker(), false)];
    const it = page(roster({ actors: off }));
    await screen.findByRole('button', { name: 'Add actor' });
    screen.getByText('Off next run');
    await click('mm-spot-2');
    expect(screen.queryByRole('button', { name: 'Apply now' })).toBeNull();
    await click('Stop now');
    expect(it.sent[0]?.body).toEqual({ revision: '3', actors: off, now: ['mm-spot-2'] });
  });

  it.each([
    ['Deactivate…', 'Deactivate now'],
    ['Deactivate…', 'From next run'],
    ['Remove…', 'Remove'],
  ])('%s, then %s: sends nothing when another administrator removed it', async (ask, button) => {
    const moving = changes({ actors: [{ ...closing, state: 'changing' }] });
    const it = page(roster({ live: moving }));
    await screen.findByRole('button', { name: 'Add actor' });
    await userEvent.click(screen.getByRole('checkbox', { name: 'Select mm-spot-2' }));
    await click(ask);
    it.service.at = roster({
      revision: '4',
      actors: [],
      running: { revision: '3', source: 'stored', actors: [] },
      live: changes({ actors: [closing] }),
    });
    it.read(2000);
    await screen.findByText('Closing');
    // The name stays, though the roster has it no more.
    screen.getByRole('dialog', { name: `${ask.replace('…', '')} mm-spot-2?` });
    await inDialog(button);
    await screen.findByText('mm-spot-2 was already removed.');
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(it.sent).toEqual([]);
  });

  it('sends nothing for one that was turned off already', async () => {
    const off = [entry('mm-spot-2', maker(), false)];
    const moving = changes({ actors: [{ ...closing, state: 'changing' }] });
    const it = page(roster({ live: moving }));
    await screen.findByRole('button', { name: 'Add actor' });
    await userEvent.click(screen.getByRole('checkbox', { name: 'Select mm-spot-2' }));
    await click('Deactivate…');
    it.service.at = roster({ revision: '4', actors: off, live: moving });
    it.read(2000);
    await screen.findByText('Off next run');
    await inDialog('From next run');
    await screen.findByText('mm-spot-2 was already off.');
    expect(it.sent).toEqual([]);
  });

  it('stops now one that another administrator turned off from the next run', async () => {
    const off = [entry('mm-spot-2', maker(), false)];
    const moving = changes({ actors: [{ ...closing, state: 'changing' }] });
    const it = page(roster({ live: moving }));
    await screen.findByRole('button', { name: 'Add actor' });
    await userEvent.click(screen.getByRole('checkbox', { name: 'Select mm-spot-2' }));
    await click('Deactivate…');
    it.service.at = roster({ revision: '4', actors: off, live: moving });
    it.read(2000);
    await screen.findByText('Off next run');
    await inDialog('Deactivate now');
    expect(it.sent[0]?.body).toEqual({ revision: '4', actors: off, now: ['mm-spot-2'] });
  });

  it('closes nothing at once when nothing is left, or the run ended', async () => {
    const gone = { actors: [], running: { revision: '3', source: 'stored', actors: [] } as const };
    const at = (more: Partial<Changes>) =>
      roster({ revision: '4', ...gone, live: changes({ actors: [closing], ...more }) });
    const it = page(at({}));
    await screen.findByText('Closing');
    await click('mm-spot-2');
    await click('Close now…');
    within(screen.getByRole('dialog')).getByText(/^1\.50 of 3\.00 XYZ are left to close\./);
    it.service.at = at({ actors: [{ ...closing, state: 'off', left: '0' }] });
    it.read(2000);
    await within(screen.getByRole('dialog')).findByText('Nothing is left to close.');
    const buttons = () =>
      within(screen.getByRole('dialog'))
        .getAllByRole('button')
        .map((b) => b.textContent);
    expect(buttons()).toEqual(['Close']);
    cleanup();

    const other = page(at({}));
    await screen.findByText('Closing');
    await click('mm-spot-2');
    await click('Close now…');
    other.service.at = at({ over: true });
    other.read(2000);
    await within(screen.getByRole('dialog')).findByText('The run ended. Nothing is left to close.');
    expect(buttons()).toEqual(['Close']);
    await inDialog('Close');
    expect(screen.queryByRole('dialog')).toBeNull();
    expect([...it.sent, ...other.sent]).toEqual([]);
  });

  it('says what was done in the run it was done in only', async () => {
    const it = page(roster());
    await screen.findByRole('button', { name: 'Add actor' });
    await userEvent.click(screen.getByRole('checkbox', { name: 'Select mm-spot-2' }));
    await click('Deactivate…');
    await inDialog('From next run');
    await screen.findByText('mm-spot-2 off from the next run.');
    it.read(2000);
    screen.getByText('mm-spot-2 off from the next run.');
    it.read(4000, 'r-2');
    expect(screen.queryByText('mm-spot-2 off from the next run.')).toBeNull();
  });

  it('takes no change once it ended', async () => {
    page(roster({ live: changes({ over: true }) }));
    await screen.findByRole('button', { name: 'Add actor' });
    await click('mm-spot-2');
    expect(screen.queryByRole('button', { name: 'Apply now' })).toBeNull();
    screen.getByText(/This run stays as it is/);
  });
});

/** Two administrators, each with the page open, over one service that keeps
    the revision as the real one does. */
describe('two administrators', () => {
  const two = entry('mm-spot-3', maker(11));
  const both: Actor[] = [actor, { ...actor, id: 10_002, name: two.id, entry: two.id }];
  const off = (e: Entry): Standing => ({
    id: e.id,
    name: e.name,
    state: 'off',
    left: '0',
    of: '0',
    atOnce: false,
  });

  function office() {
    const service = {
      at: roster({
        actors: [one, two],
        running: { revision: '3', source: 'stored', actors: [one, two] },
      }),
      reads: 0,
      sent: [] as { revision: string; actors: Entry[]; now?: string[] }[],
    };
    vi.stubGlobal(
      'fetch',
      vi.fn((_url: string, init?: RequestInit) => {
        if (typeof init?.body !== 'string') {
          service.reads += 1;
          return Promise.resolve(new Response(JSON.stringify(service.at)));
        }
        const body = JSON.parse(init.body) as (typeof service.sent)[number];
        service.sent.push(body);
        if (body.revision !== service.at.revision)
          return Promise.resolve(
            new Response(JSON.stringify({ error: 'the roster changed since it was read' }), {
              status: 409,
            }),
          );
        const { running, live: was } = service.at;
        const now = body.now ?? [];
        const gone = running.actors.filter(
          (e) => now.includes(e.id) && !body.actors.some((a) => a.id === e.id),
        );
        service.at = roster({
          revision: `${service.at.revision}1`,
          actors: body.actors,
          running: { ...running, actors: running.actors.filter((e) => !gone.includes(e)) },
          live: changes({
            changes: now.length,
            actors: [...(was?.actors ?? []), ...gone.map(off)],
          }),
        });
        return Promise.resolve(new Response(JSON.stringify(service.at)));
      }),
    );
    const pages = (at: number) => (
      <>
        <section aria-label="A">
          <Kept at={at} runId="r-1" actors={both} />
        </section>
        <section aria-label="B">
          <Kept at={at} runId="r-1" actors={both} />
        </section>
      </>
    );
    const shown = render(pages(0));
    return {
      service,
      /** The state is read every two seconds. */
      until: (at: number) => {
        for (let t = 2000; t <= at; t += 2000) shown.rerender(pages(t));
      },
    };
  }
  const of = (who: string) => within(screen.getByRole('region', { name: who }));
  const removeNow = async (who: string, id: string) => {
    await userEvent.click(of(who).getByRole('checkbox', { name: `Select ${id}` }));
    await userEvent.click(of(who).getByRole('button', { name: 'Remove…' }));
    await inDialog('Remove now');
    await of(who).findByText(`${id}: changed in this run, and saved for the next ones.`);
  };
  const rowOf = (who: string, id: string) => {
    const row = of(who).getByRole('button', { name: id }).closest('tr');
    if (row === null) throw new Error(`no row of ${id}`);
    return within(row);
  };

  it('one sees what the other changed in this run within seconds', async () => {
    const it = office();
    await of('A').findByRole('button', { name: 'Add actor' });
    await of('B').findByRole('button', { name: 'Add actor' });
    await removeNow('A', two.id);
    expect(rowOf('B', two.id).queryByText('Removed')).toBeNull();
    it.until(4000);
    await rowOf('B', two.id).findByText('Removed');
    rowOf('B', two.id).getByText('Off');
    expect(of('B').queryByRole('checkbox', { name: `Select ${two.id}` })).toBeNull();
    // Each page read it once more, not with every reading of the state.
    expect(it.service.reads).toBe(4);
  });

  it('what is typed stays, and is not saved over what the other did', async () => {
    const it = office();
    await of('A').findByRole('button', { name: 'Add actor' });
    await of('B').findByRole('button', { name: 'Add actor' });
    await userEvent.click(of('B').getByRole('button', { name: one.id }));
    const levels = () => of('B').getByLabelText<HTMLInputElement>(/Levels a side/);
    await userEvent.clear(levels());
    await userEvent.type(levels(), '12');
    const field = levels();
    await removeNow('A', two.id);
    it.until(4000);
    await rowOf('B', two.id).findByText('Removed');
    // The same form, with what was typed in it.
    expect(levels()).toBe(field);
    expect(field.value).toBe('12');
    const save = () => userEvent.click(of('B').getByRole('button', { name: 'Save for next run' }));
    await save();
    await of('B').findByText(
      'Not saved. Another administrator changed the actors. They are up to date now: try again.',
    );
    expect(it.service.sent).toHaveLength(1);
    expect(levels().value).toBe('12');
    await save();
    await of('B').findByText(`${one.id} saved.`);
    expect(it.service.sent[1]).toEqual({
      revision: '31',
      actors: [entry(one.id, maker(12))],
    });
    // What was done stays said while the other one is read again.
    it.until(12_000);
    await vi.waitFor(() => {
      expect(rowOf('A', one.id).queryByText('Changed next run')).not.toBeNull();
    });
    of('B').getByText(`${one.id} saved.`);
  });
});

describe('what a change did', () => {
  it('names who has it, and who waits', () => {
    const waiting = [{ id: 'b', name: 'b', reason: 'another type' }];
    const of = roster({ actors: [entry('a'), entry('b')], live: changes({ waiting }) });
    const was = roster({ running: { revision: '3', source: 'stored', actors: [entry('a')] } });
    expect(takenText(of, ['a', 'b'], was)).toBe(
      'a: changed in this run, and saved for the next ones. b waits for the next run. Another type.',
    );
  });

  it('says which was not running, by the name it had', () => {
    const saved = { ...entry('value-9'), name: 'saved-only' };
    const stopped = entry('c', maker(), false);
    const running = (...actors: Entry[]) => ({
      running: { revision: '3', source: 'stored' as const, actors },
    });
    const was = roster({ actors: [entry('a'), saved, stopped], ...running(entry('a'), stopped) });
    const after = (...actors: Entry[]) => roster({ actors, ...running() });
    expect(takenText(after(), ['value-9'], was)).toBe(
      'saved-only: removed. It was not running in this run.',
    );
    expect(takenText(after(), ['a', 'value-9', 'c'], was)).toBe(
      'a: changed in this run, and saved for the next ones. saved-only, c: removed. They were not running in this run.',
    );
    expect(takenText(after({ ...saved, enabled: false }), ['value-9'], was)).toBe(
      'saved-only: saved for the next runs. It is not running in this one.',
    );
  });

  it('finds those this run has otherwise, whether on, off or gone', () => {
    const actors = [entry('a'), entry('b'), entry('c', maker(), false), entry('d')];
    const of = roster({ running: { revision: '3', source: 'stored', actors } });
    const next = [entry('a'), entry('b', maker(11)), entry('e'), entry('f', maker(), false)];
    expect(unlike(of, next)).toEqual(['b', 'd', 'e']);
  });
});
