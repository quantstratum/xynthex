// @vitest-environment jsdom
// What a change of the actors changed, in the audit log (QA N224 and N225).
import { cleanup, render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, expect, it, vi } from 'vitest';
import type { ActorChange, AuditEntry, RosterChange } from '../src/admin/api';
import { AuditLog } from '../src/admin/AuditLog';
import { changedOf, parametersFile, summary } from '../src/admin/changes';

const value7: ActorChange = {
  actor: 'value-7',
  type: 'value',
  change: 'changed',
  fields: [
    { key: 'delayNs', old: '250000000', new: '500000' },
    { key: 'exitBps', old: '5', new: '4' },
    { key: 'maxLots', old: '1000', new: '25000' },
    { key: 'meanGapNs', old: '6000000000', new: '1500000000' },
    { key: 'weight', old: '105', new: '200' },
  ],
};
const retail = (n: number): ActorChange => ({
  actor: `retail-${String(n)}`,
  type: 'retail',
  change: 'changed',
  enabled: false,
});
const of = (...actors: ActorChange[]): RosterChange => ({ actors, cut: 0 });

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

/** The names the service gives in the CSV are those of the form: after a
    change of a field, `npx vitest run adminChanges -u` writes them again. */
it('gives the service the names and units of the form', async () => {
  await expect(parametersFile()).toMatchFileSnapshot(
    '../../crates/xynthex-auth/src/parameters.json',
  );
});

it('says a change with the names, the units and the order of the form', () => {
  expect(changedOf(value7)).toEqual([
    ['Looks every', '6,000 → 1,500 ms'],
    ['Value seen late by', '250 → 0.5 ms'],
    ['Weight of what it sees', '10.5 → 20 %'],
    ['Closes at', '5 → 4 bps'],
    ['Largest order', '1,000 → 25,000 lots'],
  ]);
  const relation: ActorChange = {
    actor: 'new',
    was: 'old',
    type: 'relation',
    change: 'changed',
    fields: [
      { key: 'relations', old: 'calendar', new: 'calendar+perpBasis' },
      { key: 'tau', old: null, new: '0.75' },
      { key: 'marketData.floorNs', old: '5000', new: null },
      { key: 'odd', old: 'x', new: '1000' },
    ],
  };
  expect(changedOf(relation)).toEqual([
    ['Name', 'old → new'],
    ['Relations', 'Calendar → Calendar, Perp basis'],
    ['Least edge per package', '— → 0.75 USDC'],
    ['Market data latency', '5 us → —'],
    // One the form does not have, as it is kept.
    ['odd', 'x → 1000'],
  ]);
});

it('says a long change in a few lines, each actor once', () => {
  const many = Array.from({ length: 46 }, (_, n) => retail(n + 1));
  expect(summary(of(value7, ...many))).toEqual([
    'Deactivated retail-1, retail-2, retail-3 and 43 more',
    'value-7: Looks every 6,000 → 1,500 ms; Value seen late by 250 → 0.5 ms; ' +
      'Weight of what it sees 10.5 → 20 % and 2 more',
  ]);
  // The entry already names an only one.
  expect(summary(of(retail(1)))).toEqual(['Deactivated']);
  expect(summary(of({ ...value7, fields: value7.fields?.slice(1, 2) ?? [] }))).toEqual([
    'Closes at 5 → 4 bps',
  ]);
  const four = [1, 2, 3, 4].map((n) => ({ ...value7, actor: `v-${String(n)}` }));
  expect(summary({ actors: four, cut: 1200 }).slice(3)).toEqual([
    '1 more',
    '1,200 more changes were not kept: too many at once',
  ]);
});

/** QA N266. */
it('says apart what a change of the run only saved for the next one', async () => {
  const maker = (...fields: readonly [key: string, old: string, now: string][]): ActorChange => ({
    actor: 'mm-fut-2',
    type: 'maker',
    change: 'changed',
    fields: fields.map(([key, old, now]) => ({ key, old, new: now })),
  });
  const ran = maker(['limit', '15000', '48000'], ['size', '90', '61']);
  const levels = maker(['levels', '5', '6']);
  const both = 'Size 90 → 61 lots; Inventory limit 15,000 → 48,000 lots';
  expect(summary(of(ran))).toEqual([both]);
  expect(summary({ actors: [ran], saved: [levels], cut: 0 })).toEqual([
    both,
    'Levels a side 5 → 6 (next run)',
  ]);
  expect(summary({ actors: [ran], saved: [retail(1)], cut: 0 })).toEqual([
    `mm-fut-2: ${both}`,
    'Deactivated retail-1 (next run)',
  ]);
  const entry: AuditEntry = {
    id: 1,
    at: 1_798_693_920,
    by: 'ops',
    area: 'actors',
    action: 'Change actors now',
    target: 'mm-fut-2',
    before: 'revision 1',
    after: 'revision 2',
    result: 'ok',
    changes: { actors: [], saved: [levels], cut: 0 },
  };
  vi.stubGlobal(
    'fetch',
    vi.fn((url: string) =>
      Promise.resolve(
        new Response(
          JSON.stringify(
            url.includes('/audit') ? { entries: [entry], total: 1 } : { administrators: [] },
          ),
        ),
      ),
    ),
  );
  render(<AuditLog onError={() => false} />);
  await userEvent.click(
    await screen.findByRole('button', { name: 'Change actors now · mm-fut-2' }),
  );
  screen.getByRole('heading', { name: 'mm-fut-2 · Market maker · next run' });
});

it('opens the whole change from its row, and leaves an old entry as it was', async () => {
  const entry = (id: number, more: Partial<AuditEntry>): AuditEntry => ({
    id,
    at: 1_798_693_920,
    by: 'ops',
    area: 'actors',
    action: 'Change actors',
    target: '',
    before: 'revision 1',
    after: 'revision 2',
    result: 'ok',
    ...more,
  });
  const many = Array.from({ length: 46 }, (_, n) => retail(n + 1));
  const entries = [
    entry(2, { target: '47 actors', changes: of(value7, ...many) }),
    entry(1, { target: 'configured value-7 delayNs 5 → 6 and 2 more', changes: null }),
  ];
  vi.stubGlobal(
    'fetch',
    vi.fn((url: string) =>
      Promise.resolve(
        new Response(
          JSON.stringify(url.includes('/audit') ? { entries, total: 2 } : { administrators: [] }),
        ),
      ),
    ),
  );
  const user = userEvent.setup();
  render(<AuditLog onError={() => false} />);
  const button = await screen.findByRole('button', { name: 'Change actors · 47 actors' });
  screen.getByText('Change actors · configured value-7 delayNs 5 → 6 and 2 more');
  expect(screen.queryByText(/retail-46/)).toBeNull();
  await user.click(button);
  const drawer = screen.getByRole('heading', { name: 'Change actors' }).closest('[role]');
  if (!(drawer instanceof HTMLElement)) throw new Error('no drawer');
  within(drawer).getByText(/retail-46$/);
  within(drawer).getByRole('heading', { name: 'Deactivated · 46' });
  within(drawer).getByRole('heading', { name: 'value-7 · Value' });
  within(drawer).getByText('1,000 → 25,000 lots');
  await user.keyboard('{Escape}');
  expect(screen.queryByText(/retail-46/)).toBeNull();
  expect(document.activeElement).toBe(button);
});

/** QA N264. */
it('a change opened over another leaves the focus on its own row', async () => {
  const entries = [1, 2].map((id): AuditEntry => ({
    id,
    at: 1_798_693_920,
    by: 'ops',
    area: 'actors',
    action: 'Change actors',
    target: `${String(id)} actors`,
    before: 'revision 1',
    after: 'revision 2',
    result: 'ok',
    changes: of(retail(id)),
  }));
  vi.stubGlobal(
    'fetch',
    vi.fn((url: string) =>
      Promise.resolve(
        new Response(
          JSON.stringify(url.includes('/audit') ? { entries, total: 2 } : { administrators: [] }),
        ),
      ),
    ),
  );
  const user = userEvent.setup();
  render(<AuditLog onError={() => false} />);
  await user.click(await screen.findByRole('button', { name: 'Change actors · 1 actors' }));
  const second = screen.getByRole('button', { name: 'Change actors · 2 actors' });
  await user.click(second);
  await user.keyboard('{Escape}');
  expect(screen.queryByRole('heading', { name: 'Change actors' })).toBeNull();
  expect(document.activeElement).toBe(second);
});

/** QA N228. */
it('closes the change with a new filter, and leaves the focus on it', async () => {
  const one: AuditEntry = {
    id: 2,
    at: 1_798_693_920,
    by: 'ops',
    area: 'actors',
    action: 'Change actors',
    target: 'value-7',
    before: 'revision 1',
    after: 'revision 2',
    result: 'ok',
    changes: of(value7),
  };
  vi.stubGlobal(
    'fetch',
    vi.fn((url: string) => {
      const entries = url.includes('area=sign_in') ? [] : [one];
      return Promise.resolve(
        new Response(
          JSON.stringify(url.includes('/audit') ? { entries, total: 1 } : { administrators: [] }),
        ),
      );
    }),
  );
  const user = userEvent.setup();
  render(<AuditLog onError={() => false} />);
  const row = { name: 'Change actors · value-7' };
  const detail = () => screen.queryByRole('heading', { name: 'Change actors' });
  await user.click(await screen.findByRole('button', row));
  expect(detail()).not.toBeNull();
  await user.click(screen.getByRole('button', { name: 'Sign in' }));
  await screen.findByText('No entries match');
  const all = screen.getByRole('button', { name: 'All' });
  await user.click(all);
  await screen.findByRole('button', row);
  expect(detail()).toBeNull();
  expect(document.activeElement).toBe(all);
  await user.click(screen.getByRole('button', row));
  const period = screen.getByLabelText('Period');
  await user.selectOptions(period, 'All time');
  await screen.findByRole('button', row);
  expect(detail()).toBeNull();
  expect(document.activeElement).toBe(period);
});
