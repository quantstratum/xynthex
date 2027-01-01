// @vitest-environment jsdom
// What is typed of the actors and not saved: when the page is left, when the
// session ends, and in whose hands it stays (QA N226 and N227).
import { act, cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { Admin } from '../src/admin/Admin';
import type { Config, Entry, Roster } from '../src/admin/roster';

const maker: Config = {
  type: 'maker',
  book: 'spot',
  levels: 10,
  step: 2,
  size: 100,
  sizeStep: 0,
  halfSpread: '0.0005',
  skew: '0.0005',
  limit: 5000,
  requoteMove: '0',
  refillNs: 5_000_000,
  fairWeight: '0',
  pastLimit: 0,
};
const entry = (id: string, more: Config = maker): Entry => ({
  id,
  name: id,
  enabled: true,
  actor: more,
});
const factory = [entry('mm-spot-2'), entry('mm-spot-3', { ...maker, halfSpread: '0.0007' })];
const roster = (revision: string, actors: readonly Entry[] = factory): Roster => ({
  revision,
  source: 'stored',
  actors,
  factory,
  running: { revision: '3', source: 'stored', actors: factory },
  problem: null,
  limits: { ordersPerSecond: 7300 },
  ordersPerSecond: { all: 1590, base: 1420 },
});

/** The service: who is signed in, the actors it has, and what it was sent. */
function service() {
  const it = {
    who: 'ops' as string | null,
    at: roster('3'),
    sent: [] as { revision: string; actors: Entry[] }[],
  };
  const session = () => ({
    id: it.who,
    username: it.who,
    mustChangePassword: false,
    expiresAt: 4_000_000_000,
    idleSecs: 1800,
  });
  const venue = {
    runId: 'r-1',
    actors: factory.map((e, n) => ({
      id: 10_001 + n,
      name: e.name,
      family: 'marketMaker',
      kind: 'Linear',
      book: 'XYZ spot',
      params: [],
      entry: e.id,
    })),
  };
  vi.stubGlobal(
    'fetch',
    vi.fn((url: string, init?: RequestInit) => {
      const path = url.replace('/auth/admin', '');
      const method = init?.method ?? 'GET';
      const body: unknown = typeof init?.body === 'string' ? JSON.parse(init.body) : null;
      const answer = (v: unknown, status = 200) =>
        Promise.resolve(new Response(JSON.stringify(v), { status }));
      if (path === '/session' && method === 'POST') {
        it.who = (body as { username: string }).username;
        return answer(session());
      }
      if (it.who === null) return answer({ error: 'not signed in' }, 401);
      if (path === '/session' && method === 'DELETE') it.who = null;
      if (path === '/state')
        return answer({ run: { runId: 'r-1', phase: 'live' }, venue, users: [] });
      if (path === '/administrators') return answer({ administrators: [] });
      if (path === '/roster' && method === 'PUT') {
        const sent = body as { revision: string; actors: Entry[] };
        it.sent.push(sent);
        it.at = roster(`${sent.revision}+`, sent.actors);
      }
      return answer(path === '/roster' ? it.at : session());
    }),
  );
  return it;
}
type User = ReturnType<typeof userEvent.setup>;

const open = async (user: User, name: string) => {
  await loaded();
  await user.click(screen.getByRole('button', { name }));
};
const levels = () => screen.getByLabelText<HTMLInputElement>(/^Levels a side/);
const type = async (user: User, text: string) => {
  await user.clear(levels());
  await user.type(levels(), text);
};
const save = (user: User) => user.click(screen.getByRole('button', { name: 'Save for next run' }));
const signInAs = async (user: User, name: string) => {
  await screen.findByLabelText('Password');
  await user.clear(screen.getByLabelText('Username'));
  await user.type(screen.getByLabelText('Username'), name);
  await user.type(screen.getByLabelText('Password'), 'a long password');
  await user.click(screen.getByRole('button', { name: /^Sign in/ }));
  await loaded();
};
/** The list of actors, whose page loads apart: its first load can take longer
    than a query waits on a busy host. */
const loaded = () => screen.findByRole('button', { name: 'Add actor' }, { timeout: 10_000 });
/** Whether the browser asks before it leaves the page. */
const asks = () => {
  const e = new Event('beforeunload', { cancelable: true });
  window.dispatchEvent(e);
  return e.defaultPrevented;
};

beforeEach(() => {
  location.hash = '#actors';
});
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it('asks before the page is left only while something is not saved', async () => {
  service();
  const listens = vi.spyOn(window, 'addEventListener');
  const listening = () => listens.mock.calls.some(([what]) => what === 'beforeunload');
  const user = userEvent.setup();
  render(<Admin />);
  await open(user, 'mm-spot-2');
  expect(listening()).toBe(false);
  await type(user, '48');
  expect(asks()).toBe(true);
  // In another section too.
  await user.click(screen.getByRole('link', { name: 'Administrators' }));
  await waitFor(() => {
    expect(screen.queryByRole('button', { name: 'Add actor' })).toBeNull();
  });
  expect(asks()).toBe(true);
  await user.click(screen.getByRole('link', { name: 'Actors' }));
  await open(user, 'mm-spot-2');
  await save(user);
  await screen.findByText('mm-spot-2 saved.');
  expect(asks()).toBe(false);
});

it('keeps what was typed when the session ends while it is saved', async () => {
  const it = service();
  const user = userEvent.setup();
  render(<Admin />);
  await open(user, 'mm-spot-2');
  await type(user, '48');
  it.who = null;
  await save(user);
  await screen.findByRole('heading', { name: 'Session ended' });
  screen.getByText(/were not saved: they are kept for ops while this page stays open/);
  expect(asks()).toBe(true);
  expect(
    JSON.stringify([Object.entries(localStorage), Object.entries(sessionStorage)]),
  ).not.toContain('48');
  await signInAs(user, 'ops');
  await screen.findByText('Unsaved changes');
  await open(user, 'mm-spot-2');
  expect(levels().value).toBe('48');
  await save(user);
  await screen.findByText('mm-spot-2 saved.');
  expect(it.sent).toHaveLength(1);
  expect(it.sent[0]?.actors[0]?.actor.levels).toBe(48);
});

it('does not write over what another administrator saved meanwhile without a word', async () => {
  const it = service();
  const user = userEvent.setup();
  render(<Admin />);
  await open(user, 'mm-spot-2');
  await type(user, '48');
  it.who = null;
  await save(user);
  it.at = roster('7', [entry('mm-spot-2', { ...maker, levels: 30, size: 7 }), ...factory.slice(1)]);
  await signInAs(user, 'ops');
  await open(user, 'mm-spot-2');
  await save(user);
  await screen.findByText(/Not saved. Another administrator changed the actors/);
  expect(it.sent).toHaveLength(0);
  screen.getByText('was 30');
  expect(levels().value).toBe('48');
  await save(user);
  await screen.findByText('mm-spot-2 saved.');
  expect(it.sent[0]?.revision).toBe('7');
  expect(it.sent[0]?.actors[0]?.actor).toEqual({ ...maker, levels: 48, size: 7 });
});

it('says so when another administrator removed the actor meanwhile', async () => {
  const it = service();
  const user = userEvent.setup();
  render(<Admin />);
  await open(user, 'mm-spot-2');
  await type(user, '48');
  it.who = null;
  await save(user);
  it.at = roster('7', factory.slice(1));
  await signInAs(user, 'ops');
  await screen.findByText('Not saved. Another administrator removed mm-spot-2.');
  expect(asks()).toBe(false);
});

it('gives it to nobody else, nor to who signed out', async () => {
  const it = service();
  const user = userEvent.setup();
  render(<Admin />);
  const typeAndSee = async () => {
    await open(user, 'mm-spot-2');
    await type(user, '48');
    screen.getByText('Unsaved changes');
  };
  const nothing = async (name: string) => {
    await signInAs(user, name);
    expect(screen.queryByText('Unsaved changes')).toBeNull();
    expect(asks()).toBe(false);
  };
  await typeAndSee();
  it.who = null;
  await save(user);
  await nothing('night');
  // Nor is it there for the first one after another.
  await typeAndSee();
  it.who = null;
  await save(user);
  await nothing('ops');
  await typeAndSee();
  await user.click(screen.getByRole('button', { name: 'Sign out' }));
  await screen.findByRole('heading', { name: 'Sign in' });
  expect(asks()).toBe(false);
  await nothing('ops');
  // Signing out of a session that had ended is signing out.
  await typeAndSee();
  it.who = null;
  await user.click(screen.getByRole('button', { name: 'Sign out' }));
  await screen.findByRole('heading', { name: 'Session ended' });
  expect(screen.queryByText(/they are kept/)).toBeNull();
  await nothing('ops');
});

it('follows who signs in, in another tab', async () => {
  const it = service();
  const user = userEvent.setup();
  render(<Admin />);
  await open(user, 'mm-spot-2');
  await type(user, '48');
  it.who = 'night';
  act(() => {
    document.dispatchEvent(new Event('visibilitychange'));
  });
  await screen.findByText('night');
  await loaded();
  expect(screen.queryByText('Unsaved changes')).toBeNull();
  expect(screen.queryByLabelText(/^Levels a side/)).toBeNull();
});

it('keeps a new actor, and a copy, that are not added yet', async () => {
  const it = service();
  const user = userEvent.setup();
  render(<Admin />);
  await open(user, 'Add actor');
  // Only opened: nothing to lose.
  expect(asks()).toBe(false);
  await type(user, '21');
  await user.click(screen.getByRole('checkbox', { name: 'Select mm-spot-3' }));
  await user.click(screen.getByRole('button', { name: 'Duplicate…' }));
  await type(user, '33');
  await user.click(screen.getByRole('link', { name: 'Administrators' }));
  await waitFor(() => {
    expect(screen.queryByRole('button', { name: 'Add actor' })).toBeNull();
  });
  expect(asks()).toBe(true);
  await user.click(screen.getByRole('link', { name: 'Actors' }));
  await screen.findByText('New actor not added yet');
  const row = screen.getByRole('button', { name: 'mm-spot-3' }).closest('tr');
  if (row === null) throw new Error('no row');
  within(row).getByText('Copy not added yet');
  await open(user, 'Add actor');
  expect(levels().value).toBe('21');
  await user.click(screen.getByRole('button', { name: 'Add for next run' }));
  await screen.findByText(/added\.$/);
  expect(it.sent[0]?.actors.at(-1)?.actor.levels).toBe(21);
  expect(screen.queryByText('New actor not added yet')).toBeNull();
  await user.click(screen.getByRole('checkbox', { name: 'Select mm-spot-3' }));
  await user.click(screen.getByRole('button', { name: 'Duplicate…' }));
  expect(levels().value).toBe('33');
  await user.click(screen.getByRole('button', { name: 'Cancel' }));
  expect(screen.queryByText('Copy not added yet')).toBeNull();
  expect(asks()).toBe(false);
});
