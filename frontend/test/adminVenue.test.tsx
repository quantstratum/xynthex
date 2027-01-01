// @vitest-environment jsdom
// The panel's view of the venue (ADR 0033): the overview, the actors, the
// accounts and the control of the run.
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ago, atRiskOf, rowsOf } from '../src/admin/Accounts';
import { Admin } from '../src/admin/Admin';
import { alertsOf, liquidationsOf } from '../src/admin/Overview';
import {
  EVERY_MS,
  activityFacts,
  paramText,
  perSecond,
  phaseText,
  waitingText,
  whyIdle,
  type Account,
  type Actor,
  type History,
  type Liquidated,
  type Position,
  type RosterProblem,
  type Run,
  type Venue,
  type VenueState,
} from '../src/admin/venue';

const session = {
  id: 'a1',
  username: 'ops',
  mustChangePassword: false,
  expiresAt: 4_000_000_000,
  idleSecs: 1800,
};
const account = (id: number, more: Partial<Account> = {}): Account => ({
  id,
  cash: '1000.000000',
  base: '0',
  equity: '1234567.891000',
  change: '-77018.204000',
  trading: '-18.204000',
  state: 'healthy',
  openOrders: '1200',
  orders: '5000',
  rejected: '3',
  volume: '8402.1',
  sessions: 0,
  liquidated: null,
  hedge: false,
  positions: 1,
  net: '-3.1',
  ...more,
});
const run: Run = {
  runId: '194af656-0000',
  phase: 'live',
  k: '1',
  previous: { runId: '7f3a0142', verification: 'verified' },
};
const recording: History = {
  state: 'ok',
  written: '52410',
  dropped: '0',
  accountDropped: '0',
  restartStreak: '0',
  failed: null,
};
const venue: Venue = {
  runId: run.runId,
  t: '1000000000',
  index: '1367.79',
  liquidations: '3',
  actors: [
    {
      id: 11,
      name: 'mm-spot-1',
      family: 'marketMaker',
      kind: 'Linear',
      book: 'XYZ spot',
      params: [{ name: 'Levels', value: '30', unit: 'a side' }],
    },
    {
      id: 17,
      name: 'mm-perp-1',
      family: 'marketMaker',
      kind: 'Linear',
      book: 'XYZ-PERP',
      params: [],
    },
    { id: 1001, name: 'retail-1', family: 'retail', kind: 'Retail', book: 'Spot', params: [] },
  ],
  books: [
    {
      kind: 'spot',
      instruments: 1,
      openOrders: '1200',
      orders: '5000',
      trades: '40',
      volume: '8402.1',
      openInterest: null,
    },
  ],
  accounts: [
    account(11),
    account(17, { state: 'default', equity: '-5' }),
    account(100_001, { sessions: 2 }),
  ],
};
const user = (id: number, kind: 'google' | 'temporary', lastSeenAt: number) => ({
  account: id,
  kind,
  email: kind === 'google' ? 'a***@example.com' : null,
  createdAt: 1_798_000_000,
  lastSeenAt,
});
const state: VenueState = {
  run,
  venue,
  users: [user(100_000, 'google', 2_000), user(100_001, 'temporary', 1_000)],
};

/** A fake service; what it was sent, and its state, which a test may change. */
function service(at: string, first: VenueState = state) {
  location.hash = at;
  const net: Position = {
    symbol: 'XYZ-PERP',
    side: null,
    quantity: '-3.1',
    entryPrice: '1001.5',
    upnl: '-12.5',
  };
  const it = {
    positions: [net] as readonly Position[],
    state: first,
    sent: [] as string[],
    refuse: null as string | null,
    active: 0,
  };
  vi.stubGlobal(
    'fetch',
    vi.fn((url: string, init?: RequestInit) => {
      const path = url.replace('/auth/admin', '');
      const answer = (body: unknown, status = 200) =>
        Promise.resolve(new Response(JSON.stringify(body), { status }));
      if (path === '/session/active') {
        it.active += 1;
        return answer({ active: true });
      }
      if (init?.method === 'POST') {
        it.sent.push(`${path} ${typeof init.body === 'string' ? init.body : ''}`.trim());
        return it.refuse === null ? answer({ accepted: true }) : answer({ error: it.refuse }, 409);
      }
      if (path === '/session') return answer(session);
      if (path === '/state') return answer(it.state);
      if (path === '/accounts/100001')
        return answer({
          account: account(100_001),
          positions: it.positions,
        });
      return answer({ error: 'none' }, 404);
    }),
  );
  return it;
}

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const row = (name: string) => {
  const tr = screen.getAllByText(name).map((e) => e.closest('tr'));
  const found = tr.find((e) => e !== null);
  if (found == null) throw new Error(`no row ${name}`);
  return within(found);
};

describe('the overview', () => {
  it('opens first, and says what needs attention', async () => {
    service('');
    render(<Admin />);
    await screen.findByText('mm-perp-1 is in default');
    expect(document.title).toBe('Overview · Xynthex Admin');
    screen.getByText('Index 1,367.79 · 1 instruments');
    // Spot has no open interest: that is not zero.
    row('XYZ spot').getByText('n/a');
    row('XYZ spot').getByText('8,402.10 XYZ');
  });

  it('between two runs says so, and fills by itself', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    const s = service('', { run: null, venue: null, users: [] });
    render(<Admin />);
    await screen.findByText('No live run');
    expect(screen.queryByRole('button', { name: 'Stop run…' })).toBeNull();
    s.state = state;
    await act(() => vi.advanceTimersByTimeAsync(EVERY_MS));
    await screen.findByText('mm-perp-1 is in default');
  });

  it('a run before its first second shows no figure as zero', async () => {
    const { runId, actors } = venue;
    service('', { ...state, venue: { runId, actors } });
    render(<Admin />);
    await screen.findByText('Waiting for the first second of the run');
    const fact = screen.getByText('In default').parentElement;
    expect(fact?.textContent).toBe('In default—');
  });
});

describe('the overview after a change of the run', () => {
  it('counts apart the actors that are off (N244)', async () => {
    service('', { ...state, venue: { ...venue, off: [17] } });
    render(<Admin />);
    await screen.findByText('2 running, 1 off');
    const makers = screen.getByText('Market makers').parentElement;
    expect(makers?.children[1]?.textContent).toBe('1');
    expect(makers?.children[2]?.textContent).toMatch(/ live · 1 off$/);
    expect(screen.getByText('Retail').parentElement?.textContent).not.toMatch(/off/);
    cleanup();
    service('');
    render(<Admin />);
    await screen.findByText('3 in this run');
  });
});

describe('a detail opened over another (N264)', () => {
  it.each([
    ['#actors', 'mm-spot-1', 'mm-perp-1'],
    ['#accounts', '100001', '100000'],
  ])('%s: closed, it leaves the focus on its own row', async (hash, first, second) => {
    service(hash);
    const u = userEvent.setup();
    render(<Admin />);
    await u.click(await screen.findByRole('button', { name: first }));
    await u.click(screen.getByRole('button', { name: second }));
    screen.getByRole('heading', { name: second });
    await u.keyboard('{Escape}');
    expect(screen.queryByRole('complementary')).toBeNull();
    expect(document.activeElement).toBe(screen.getByRole('button', { name: second }));
  });
});

describe('the actors', () => {
  it('are listed by family and book, and open with their parameters', async () => {
    service('#actors');
    const u = userEvent.setup();
    render(<Admin />);
    await u.click(await screen.findByRole('button', { name: 'mm-spot-1' }));
    row('mm-spot-1').getByText('-18.20');
    row('mm-spot-1').getByText('1,200');
    const drawer = within(screen.getByRole('complementary'));
    expect(drawer.getByText('Levels').parentElement?.textContent).toBe('Levels30 a side');
    await u.keyboard('{Escape}');
    expect(screen.queryByRole('complementary')).toBeNull();
    expect(document.activeElement?.textContent).toBe('mm-spot-1');
    await u.click(screen.getByRole('button', { name: 'Perp 1' }));
    expect(screen.queryByText('mm-spot-1')).toBeNull();
    await u.click(screen.getByRole('tab', { name: 'Retail1' }));
    // Without an account in the state there is no figure.
    row('retail-1').getByText('No data');
  });
});

describe('what an actor does', () => {
  const actor = (more: Partial<Actor>): Actor => ({
    id: 11,
    name: 'one',
    family: 'taker',
    kind: 'Momentum',
    book: 'XYZ spot',
    params: [],
    ...more,
  });
  const idle = (more: Partial<Account> = {}) =>
    account(11, { trades: '0', requotes: '0', orders: '0', openOrders: '0', ...more });

  it('has the columns of its family, and a 0 that says what it is', async () => {
    const accounts = [
      account(11, { openOrders: '60', orders: '60', requotes: '13000', trades: '512' }),
      account(17, { openOrders: '60', orders: '60', requotes: '7', trades: '0' }),
      account(1001, { openOrders: '0', orders: '77', requotes: '0', trades: '75' }),
    ];
    service('#actors', { ...state, venue: { ...venue, accounts } });
    const u = userEvent.setup();
    render(<Admin />);
    await screen.findByRole('button', { name: 'mm-spot-1' });
    const heads = () => screen.getAllByRole('columnheader').map((h) => h.textContent);
    expect(heads().slice(5, 8)).toEqual(['Live orders', 'Requotes, run', 'Trades, run']);
    row('mm-spot-1').getByText('13,000');
    row('mm-spot-1').getByText('512');
    row('mm-perp-1').getByText('No trades yet');
    const fact = (name: string) =>
      within(screen.getByRole('complementary')).queryByText(name)?.parentElement?.textContent;
    await u.click(screen.getByRole('button', { name: 'mm-spot-1' }));
    expect(fact('Requotes, run')).toBe('Requotes, run13,000');
    expect(fact('Trades, run')).toBe('Trades, run512');
    await u.click(screen.getByRole('tab', { name: 'Retail1' }));
    expect(heads().slice(5, 7)).toEqual(['Orders, run', 'Trades, run']);
    expect(heads()).not.toContain('Live orders');
    row('retail-1').getByText('77');
    await u.click(screen.getByRole('button', { name: 'retail-1' }));
    // Its orders never rest: that is no 0 to look at.
    expect(fact('Live orders')).toBeUndefined();
    expect(fact('Orders, run')).toBe('Orders, run77');
  });

  it('of one whose orders may rest has those in the books', () => {
    const facts = (a: Actor) => activityFacts(a, account(11)).map(([name]) => name);
    expect(facts(actor({ kind: 'Limit orders' }))).toContain('Live orders');
    expect(facts(actor({}))).not.toContain('Live orders');
    // A release that does not count them says nothing of them.
    expect(facts(actor({}))).not.toContain('Trades, run');
  });

  it.each<[string, Partial<Actor>, Partial<Account>, string | null]>([
    ['that trades', {}, { trades: '3' }, null],
    [
      'that quotes behind the best',
      { family: 'marketMaker' },
      { openOrders: '60', quote: { symbol: 'XYZ-PERP', own: '3', best: '0.5' } },
      'Quotes, no trades yet: its nearest quote is 3 bps from the mid price of XYZ-PERP, and the best one is at 0.5 bps.',
    ],
    [
      'that quotes the best',
      { family: 'marketMaker' },
      { openOrders: '60', quote: { symbol: 'XYZ', own: '0.5', best: '0.5' } },
      'Quotes, no trades yet: its quote in XYZ is the best one, 0.5 bps from the mid price.',
    ],
    [
      'that has no quotes',
      { family: 'marketMaker' },
      {},
      'No trades yet: it has no quotes in the books.',
    ],
    [
      'that watches',
      { family: 'arbitrageur' },
      { edge: { best: '-0.006000', above: '0.005' } },
      'Watching: the best package leaves -0.006 USDC after fees; it trades above 0.005.',
    ],
    [
      'that has no price to watch',
      { family: 'arbitrageur' },
      { edge: { best: null, above: '0.005' } },
      'Watching: the books have no price for a whole package. It trades above 0.005 USDC after fees.',
    ],
    [
      'whose orders missed',
      { family: 'arbitrageur' },
      { orders: '12', edge: { best: '0.1', above: '0.005' } },
      'No trades yet: none of its 12 orders was filled.',
    ],
    [
      'that sends now and then',
      { family: 'retail', params: [{ name: 'One order every', value: '40', unit: 's' }] },
      {},
      'No orders yet: it sends one every 40 s on average.',
    ],
    [
      'that waits for a move',
      { params: [{ name: 'Threshold', value: '5', unit: 'bps' }] },
      {},
      'No orders yet: it waits for the price to move 5 bps.',
    ],
  ])('one %s says why it has no trades', (_, of, its, text) => {
    expect(whyIdle(actor(of), idle(its))).toBe(text);
  });

  it('of an older release, which does not count them, says nothing', () => {
    expect(whyIdle(actor({}), account(11))).toBeNull();
  });

  it('is in the detail while it is on, and not once it is off', async () => {
    const accounts = [idle({ openOrders: '60' })];
    const at = { ...state, venue: { ...venue, accounts } };
    const why = 'Quotes, no trades yet: its books lack a price on the other side.';
    service('#accounts/11', at);
    render(<Admin />);
    await screen.findByText(why);
    cleanup();
    service('#accounts/11', { ...at, venue: { ...at.venue, off: [11] } });
    render(<Admin />);
    await screen.findByRole('complementary');
    expect(screen.queryByText(why)).toBeNull();
  });
});

describe('the accounts', () => {
  it('leave the actors out, with the connected first', () => {
    const rows = rowsOf({
      ...state,
      venue: { ...venue, accounts: [...(venue.accounts ?? []), account(9)] },
    });
    expect(rows.map((r) => r.id)).toEqual([100_001, 100_000, 9]);
    expect(rows.map((r) => r.user?.kind)).toEqual(['temporary', 'google', undefined]);
  });

  it('are found by number and open with their positions', async () => {
    service('#accounts');
    const u = userEvent.setup();
    render(<Admin />);
    await screen.findByText('Not in this run');
    await u.type(screen.getByLabelText('Account number'), '0001');
    expect(screen.queryByText('100000')).toBeNull();
    await u.click(screen.getByRole('button', { name: '100001' }));
    const drawer = within(screen.getByRole('complementary'));
    const position = await drawer.findByText('XYZ-PERP · Short');
    expect(position.parentElement?.textContent).toBe(
      'XYZ-PERP · Short-3.10Entry 1,001.50uPnL -12.50',
    );
    drawer.getByText('1,234,567.89 USDC');
    const fact = (name: string) => drawer.getByText(name).parentElement?.textContent;
    expect(fact('Live orders')).toBe('Live orders1,200');
    expect(fact('Position mode')).toBe('Position modeOne way');
  });

  it('show the net delta of a market maker that hedges beside its limit (N234)', async () => {
    const p = (name: string, value: string, unit = 'XYZ') => ({ name, value, unit });
    const desk = {
      id: 11_001,
      name: 'mm-options-2',
      family: 'marketMaker' as const,
      kind: 'Desk',
      book: 'Options',
      params: [p('Delta limit', '50'), p('Hedges in', 'XYZ-PERP', ''), p('Hedges past', '1')],
    };
    const accounts = [account(11), account(11_001, { net: '-0.913204', hedges: '1069' })];
    const at = { ...state, venue: { ...venue, actors: [...venue.actors, desk], accounts } };
    const u = userEvent.setup();
    const drawer = () => within(screen.getByRole('complementary'));
    const fact = (name: string) => drawer().getByText(name).parentElement?.textContent;
    const hedges = () => {
      expect(fact('Net delta, XYZ')).toBe('Net delta, XYZ-0.91');
      expect(fact('Hedges past a delta of')).toBe('Hedges past a delta of1 XYZ');
      expect(fact('Hedges, run')).toBe('Hedges, run1,069');
      expect(drawer().getAllByText('Delta limit')[0]?.parentElement?.textContent).toBe(
        'Delta limit50 XYZ',
      );
    };
    service('#actors', at);
    render(<Admin />);
    await u.click(await screen.findByRole('button', { name: 'mm-options-2' }));
    hedges();
    drawer().getByText('Market maker · Options · hedges in the perpetual · account 11001');
    // Another market maker has the delta alone.
    await u.click(screen.getByRole('button', { name: 'mm-spot-1' }));
    expect(fact('Net delta, XYZ')).toBe('Net delta, XYZ-3.10');
    expect(drawer().queryByText('Hedges, run')).toBeNull();
    cleanup();
    service('#accounts/11001', at);
    render(<Admin />);
    await screen.findByRole('complementary');
    hedges();
    drawer().getByText(/counts each option by its delta, and the spot traded in this run/);
  });

  it('show each leg of one in hedge mode, a pair that offsets too', async () => {
    const hedged = account(100_001, { sessions: 2, hedge: true, positions: 2, net: '0' });
    const s = service('#accounts', { ...state, venue: { ...venue, accounts: [hedged] } });
    const leg = { symbol: 'XYZ-PERP', entryPrice: '1000', upnl: null };
    s.positions = [
      { ...leg, side: 'long', quantity: '5' },
      { ...leg, side: 'short', quantity: '-5' },
    ];
    const u = userEvent.setup();
    render(<Admin />);
    const cell = (await screen.findByRole('button', { name: '100001' }))
      .closest('tr')
      ?.querySelector('[data-label="Positions"]');
    expect(cell?.textContent).toBe('Hedge 2');
    await u.click(screen.getByRole('button', { name: '100001' }));
    const drawer = within(screen.getByRole('complementary'));
    const long = await drawer.findByText('XYZ-PERP · Long');
    expect(long.parentElement?.textContent).toBe('XYZ-PERP · Long+5.00Entry 1,000.00uPnL —');
    expect(drawer.getByText('XYZ-PERP · Short').parentElement?.textContent).toContain('-5.00');
  });

  it('an empty tab says what it has none of, and a search that nothing matches', async () => {
    const temporary = state.users.filter((x) => x.kind === 'temporary');
    service('#accounts', { ...state, users: temporary });
    const u = userEvent.setup();
    render(<Admin />);
    await u.click(await screen.findByRole('tab', { name: 'Google0' }));
    screen.getByText('No Google accounts yet');
    expect(screen.queryByText('No accounts match')).toBeNull();
    await u.click(screen.getByRole('tab', { name: 'Temporary1' }));
    await u.type(screen.getByLabelText('Account number'), '77');
    screen.getByText('No accounts match');
  });

  it('at risk are those in default and then the reduce only, not one that recovered', () => {
    const liquidated = { count: 1, at: 1_800_000_000, outcome: 'recovered' as const };
    const accounts = [
      account(11, { state: 'reduceOnly' }),
      account(17, { state: 'default' }),
      account(9, { state: 'default' }),
      account(100_000, { state: 'reduceOnly', liquidated }),
      account(100_001, { sessions: 2, liquidated }),
    ];
    const rows = atRiskOf({ ...state, venue: { ...venue, accounts } });
    expect(rows.map((r) => [r.id, r.actor])).toEqual([
      [9, null],
      [17, 'mm-perp-1'],
      [100_000, null],
      [11, 'mm-spot-1'],
    ]);
  });

  it('at risk open from a figure of the overview, and the browser goes back', async () => {
    service('#overview');
    const u = userEvent.setup();
    render(<Admin />);
    const link = await screen.findByRole('link', { name: /^1 in default/ });
    // Nobody is reduce only: there is nothing to go to.
    expect(screen.getByText('Reduce only').parentElement?.textContent).toBe('Reduce only0');
    expect(screen.queryByRole('link', { name: /reduce only/ })).toBeNull();
    await u.click(link);
    const tab = await screen.findByRole('tab', { name: 'At risk1' });
    expect(tab.getAttribute('aria-selected')).toBe('true');
    row('17').getByText('Actor');
    row('17').getByText('mm-perp-1');
    expect(screen.getByLabelText<HTMLInputElement>('Account number').value).toBe('');
    await u.click(screen.getByRole('button', { name: '17' }));
    within(screen.getByRole('complementary')).getByText('Actor · mm-perp-1');
    act(() => {
      history.back();
    });
    await screen.findByRole('link', { name: /^1 in default/ });
  });

  it('a link to another section takes the focus there, and Back returns it', async () => {
    const accounts = [account(17, { state: 'default' }), account(100_001, { state: 'reduceOnly' })];
    service('#overview', { ...state, venue: { ...venue, accounts } });
    const u = userEvent.setup();
    render(<Admin />);
    const focused = () => document.activeElement?.textContent;
    const follow = async (name: string | RegExp, to: string) => {
      const link = await screen.findByRole('link', { name });
      link.focus();
      await u.keyboard('{Enter}');
      await waitFor(() => {
        expect(focused()).toBe(to);
      });
    };
    const back = async (name: string | RegExp) => {
      act(() => {
        history.back();
      });
      await waitFor(() => {
        expect(document.activeElement).toBe(screen.getByRole('link', { name }));
      });
    };
    await follow(/^1 in default/, 'At risk2');
    await back(/^1 in default/);
    await follow('Open actors', 'Actors');
    await back('Open actors');
    await follow('Open actor', 'mm-perp-1');
    await back('Open actor');
    await follow('Open account', '100001');
    // Its detail closed, the focus is on its row.
    await u.keyboard('{Escape}');
    expect(document.activeElement).toBe(screen.getByRole('button', { name: '100001' }));
    await back('Open account');
    // Chosen in the menu, a section leaves the focus there.
    await u.click(screen.getByRole('link', { name: 'Accounts' }));
    await screen.findByRole('tab', { name: 'At risk2' });
    await act(() => new Promise((done) => setTimeout(done, 10)));
    expect(focused()).toBe('Accounts');
  });

  it('keep their tab in the address, which another address of the section changes', async () => {
    service('#accounts/at-risk');
    const u = userEvent.setup();
    render(<Admin />);
    await screen.findByText('mm-perp-1');
    const steps = history.length;
    await u.click(screen.getByRole('tab', { name: 'Google1' }));
    expect(location.hash).toBe('#accounts/google');
    expect(history.length).toBe(steps);
    const go = (hash: string) => {
      act(() => {
        location.hash = hash;
        window.dispatchEvent(new HashChangeEvent('hashchange'));
      });
    };
    const selected = () => screen.getByRole('tab', { selected: true }).textContent;
    go('#accounts/at-risk');
    expect(selected()).toBe('At risk1');
    go('#accounts/100001');
    expect(selected()).toBe('All2');
    within(screen.getByRole('complementary')).getByText(/^Temporary/);
    go('#accounts');
    expect(screen.queryByRole('complementary')).toBeNull();
    expect(screen.getByLabelText<HTMLInputElement>('Account number').value).toBe('');
  });

  it('at risk says so when there is none, and when nobody knows yet', async () => {
    const s = service('#accounts/at-risk', {
      ...state,
      users: [],
      venue: { ...venue, accounts: [account(11)] },
    });
    render(<Admin />);
    await screen.findByText('No accounts at risk');
    screen.getByRole('tab', { name: 'At risk0' });
    cleanup();
    s.state = { ...state, venue: { runId: venue.runId, actors: venue.actors } };
    render(<Admin />);
    await screen.findByText('Not known yet');
    screen.getByRole('tab', { name: 'At risk—' });
  });

  it('say how long ago', () => {
    expect([5, 120, 7200, 200_000].map(ago)).toEqual(['now', '2 min', '2 h', '2 d']);
  });
});

describe('a run that waits for the verification of an earlier one', () => {
  const held: Run = {
    ...run,
    phase: 'starting',
    waitingFor: 'verification',
    waitingOn: '7f3a0142-0000',
  };
  const why =
    'The next run starts once run 7f3a0142 is verified. Until then there is no run to change or stop.';

  it('says so, and for which run', async () => {
    expect(phaseText(held)).toBe('Waiting for verification');
    expect(phaseText({ ...run, phase: 'starting' })).toBe('Starting');
    expect(waitingText(run)).toBeNull();
    service('#run', { ...state, run: held });
    render(<Admin />);
    await screen.findByText(why);
    expect(screen.getByText('Phase').parentElement?.textContent).toBe(
      'PhaseWaiting for verification',
    );
    expect(screen.getByRole<HTMLButtonElement>('button', { name: '2.00×' }).disabled).toBe(true);
  });

  it('also before the exchange shows its state', async () => {
    service('', { run: held, venue: null, users: [] });
    render(<Admin />);
    await screen.findByText(new RegExp(`^${why}`));
  });
});

describe('no answer of the exchange', () => {
  const none: VenueState = { ...state, run: null, venue: null };
  const generic = /between two runs, or it does not answer/;

  it.each(['#overview', '#accounts', '#actors', '#run'])(
    'in %s, the same words, and since when after half a minute',
    async (at) => {
      vi.useFakeTimers({ shouldAdvanceTime: true, now: new Date('2026-12-31T19:08:22Z') });
      const s = service(at);
      render(<Admin />);
      await screen.findByText(/^Updated/);
      s.state = none;
      await act(() => vi.advanceTimersByTimeAsync(2 * EVERY_MS));
      screen.getByText(generic);
      await act(() => vi.advanceTimersByTimeAsync(30_000));
      screen.getByText(/The exchange has not answered since 19:08:2\d UTC\./);
      expect(screen.queryByText(generic)).toBeNull();
      // It answers: the next run waits, which is no silence.
      s.state = {
        ...none,
        run: { ...run, phase: 'starting', waitingFor: 'verification', waitingOn: '7f3a0142' },
      };
      await act(() => vi.advanceTimersByTimeAsync(EVERY_MS));
      screen.getByText(/The next run starts once run 7f3a0142 is verified/);
      expect(screen.queryByText(/has not answered/)).toBeNull();
    },
  );

  it('no time without a reading that it answered', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    service('#accounts', none);
    render(<Admin />);
    await screen.findByText(generic);
    await act(() => vi.advanceTimersByTimeAsync(40_000));
    screen.getByText(generic);
  });
});

describe('a liquidation of the run', () => {
  const at = Date.parse('2026-12-31T18:20:05Z') / 1000;
  const over = account(100_001, { liquidated: { count: 2, at, outcome: 'recovered' } });
  const been: Venue = { ...venue, accounts: [account(11), over] };

  it('stays in the overview, apart from what needs attention', async () => {
    service('', { ...state, venue: been });
    render(<Admin />);
    const notice = within(await screen.findByRole('region', { name: 'Liquidated in this run' }));
    notice.getByText('Account 100001 was liquidated at 18:20:05 UTC and recovered');
    notice.getByText('The account is healthy again. It is the last of 2.');
    expect(notice.getByRole('link').getAttribute('href')).toBe('#accounts/100001');
    expect(screen.queryByRole('region', { name: 'Needs attention' })).toBeNull();
  });

  it('is in the detail of the account and on its row', async () => {
    service('#accounts/100001', { ...state, venue: been });
    render(<Admin />);
    const drawer = within(await screen.findByRole('complementary'));
    const fact = (name: string) => drawer.getByText(name).parentElement?.textContent;
    expect(fact('Liquidations, run')).toBe('Liquidations, run2');
    expect(fact('Last liquidation')).toBe(
      'Last liquidation18:20:05 UTC: the account is healthy again',
    );
    row('100001').getByText('Liquidated in this run');
  });

  it('has those the venue is still on first, then the last ones', () => {
    const one = (id: number, after: number, outcome: Liquidated['outcome']) =>
      account(id, { liquidated: { count: 1, at: at + after, outcome } });
    const accounts = [
      one(1, 0, null),
      one(2, 50, 'recovered'),
      one(3, 40, 'closedCovered'),
      one(4, 10, 'open'),
      one(5, 60, 'recovered'),
    ];
    expect(liquidationsOf({ ...venue, accounts }).map((l) => l.href)).toEqual(
      [4, 1, 5, 2, 3].map((id) => `#accounts/${String(id)}`),
    );
  });

  it('says how each ended, last first, with the name of an actor', () => {
    const accounts = [
      account(11, { liquidated: { count: 1, at, outcome: 'closedByAdl' } }),
      account(100_001, { liquidated: { count: 1, at: at + 60, outcome: null } }),
    ];
    expect(liquidationsOf({ ...venue, accounts }).map((l) => [l.title, l.why])).toEqual([
      [
        'Account 100001 has been in liquidation since 18:21:05 UTC',
        'The venue is still closing what it holds.',
      ],
      [
        'mm-spot-1 was liquidated at 18:20:05 UTC',
        'The positions were closed by auto-deleveraging (ADL).',
      ],
    ]);
  });
});

describe('the control of the run', () => {
  it('says what the history does, and why the previous run cannot be verified', async () => {
    const failed = 'history store: disk I/O error';
    const s = service('#run', {
      ...state,
      run: {
        ...run,
        previous: { runId: '7f3a0142', verification: 'unverifiable', reason: 'io' },
        history: { ...recording, state: 'failed', failed },
      },
    });
    const fact = (name: string) => screen.getByText(name).parentElement?.textContent;
    render(<Admin />);
    await screen.findByText('This run');
    expect(fact('History')).toBe('HistoryNot recording: disk I/O error');
    expect(fact('Market releases recorded')).toBe('Market releases recorded52,410');
    expect(fact('Its verification')).toBe(
      'Its verificationCannot be verified: its files could not be read or written',
    );
    cleanup();
    s.state = state;
    render(<Admin />);
    await screen.findByText('This run');
    expect(fact('History')).toBe('HistoryOff');
  });

  it('changes the speed, and waits for the run to say it', async () => {
    const s = service('#run');
    const u = userEvent.setup();
    render(<Admin />);
    await u.click(await screen.findByRole('button', { name: '2.00×' }));
    await screen.findByText('Changing to 2.00×…');
    expect(s.sent).toEqual(['/run/speed {"speed":"2"}']);
    expect(screen.getByRole('button', { name: '1.00×' }).getAttribute('aria-pressed')).toBe('true');
    s.state = { ...state, run: { ...run, k: '2' } };
    await waitFor(
      () => {
        expect(screen.queryByText('Changing to 2.00×…')).toBeNull();
      },
      { timeout: 2 * EVERY_MS },
    );
    expect(screen.getByRole('button', { name: '2.00×' }).getAttribute('aria-pressed')).toBe('true');
  });

  it('does not say again that the speed changes once it did', async () => {
    const s = service('#run');
    const u = userEvent.setup();
    render(<Admin />);
    await u.click(await screen.findByRole('button', { name: '2.00×' }));
    await screen.findByText('Changing to 2.00×…');
    for (const k of ['2', '1']) {
      s.state = { ...state, run: { ...run, k } };
      await waitFor(
        () => {
          const on = screen.getByRole('button', { name: `${k}.00×` });
          expect(on.getAttribute('aria-pressed')).toBe('true');
        },
        { timeout: 2 * EVERY_MS },
      );
      expect(screen.queryByText(/Changing to/)).toBeNull();
    }
  }, 10_000);

  it('stops the run only after it is confirmed, and says why it could not', async () => {
    const s = service('#overview');
    s.refuse = 'no run is live';
    const u = userEvent.setup();
    render(<Admin />);
    await u.click(await screen.findByRole('button', { name: 'Stop run…' }));
    const dialog = within(screen.getByRole('dialog', { name: 'Stop run 194af656?' }));
    expect(document.activeElement?.textContent).toBe('Cancel');
    expect(s.sent).toEqual([]);
    await u.click(dialog.getByRole('button', { name: 'Stop run' }));
    expect((await dialog.findByRole('alert')).textContent).toBe(
      'The run was not stopped. No run is live.',
    );
    s.refuse = null;
    await u.click(dialog.getByRole('button', { name: 'Stop run' }));
    await waitFor(() => {
      expect(screen.queryByRole('dialog')).toBeNull();
    });
    const asked = '/run/stop {"runId":"194af656-0000"}';
    expect(s.sent).toEqual([asked, asked]);
  });

  it('gives the focus back to the button, or to the menu it was in (N261)', async () => {
    service('#run');
    const u = userEvent.setup();
    render(<Admin />);
    await screen.findByRole('heading', { name: 'Stop the run' });
    const [inMenu, inPage] = screen.getAllByRole('button', { name: 'Stop run…' });
    if (inMenu === undefined || inPage === undefined) throw new Error('no buttons');
    // As WebKit: the click leaves the focus on the page.
    const stopFrom = async (button: HTMLElement) => {
      (document.activeElement as HTMLElement).blur();
      fireEvent.click(button);
      screen.getByRole('dialog', { name: 'Stop run 194af656?' });
      await u.keyboard('{Escape}');
      expect(screen.queryByRole('dialog')).toBeNull();
    };
    await stopFrom(inPage);
    expect(document.activeElement).toBe(inPage);
    await stopFrom(inMenu);
    expect(document.activeElement).toBe(inMenu);
    const menu = screen.getByRole('button', { name: 'Menu' });
    await u.click(menu);
    await stopFrom(inMenu);
    expect(document.activeElement).toBe(menu);
  });

  it('does not stop the run after the one it asked about', async () => {
    const s = service('#overview');
    const u = userEvent.setup();
    render(<Admin />);
    await u.click(await screen.findByRole('button', { name: 'Stop run…' }));
    s.state = {
      ...state,
      run: { ...run, runId: 'bbbbbbbb-0000' },
      venue: { ...venue, runId: 'bbbbbbbb-0000' },
    };
    const dialog = within(screen.getByRole('dialog', { name: 'Stop run 194af656?' }));
    await dialog.findByText('This run has already ended.', {}, { timeout: 2 * EVERY_MS });
    await u.click(dialog.getByRole('button', { name: 'Stop run' }));
    expect(s.sent).toEqual([]);
    await u.click(dialog.getByRole('button', { name: 'Close' }));
    expect(screen.queryByRole('dialog')).toBeNull();
  });

  it('says that it is used, once a minute at most', async () => {
    const s = service('#overview');
    const u = userEvent.setup();
    render(<Admin />);
    await u.click(await screen.findByRole('link', { name: 'Accounts' }));
    await u.click(screen.getByRole('link', { name: 'Overview' }));
    expect(s.active).toBe(1);
  });
});

describe('small rules', () => {
  it('a rate needs two readings of the run', () => {
    const later: Venue = {
      ...venue,
      t: '3000000000',
      accounts: [account(11, { orders: '7001' })],
    };
    const orders = (v: Venue) => (v.accounts ?? []).filter((a) => a.id === 11).map((a) => a.orders);
    expect(perSecond(later, venue, orders)).toBe('1,001');
    expect(perSecond(later, null, orders)).toBe('—');
    expect(perSecond(venue, venue, orders)).toBe('—');
  });
  it('a parameter has its thousands apart, and no plural for one', () => {
    const p = (value: string, unit: string) => paramText({ name: 'x', value, unit });
    expect([p('1', 'ticks'), p('1000000', 'lots'), p('0.5', 'bps'), p('1', 'a side')]).toEqual([
      '1 tick',
      '1,000,000 lots',
      '0.5 bps',
      '1 a side',
    ]);
  });
  it('a run that does not replay is an error', () => {
    const calm = { ...venue, accounts: [account(11)] };
    expect(alertsOf(run, calm)).toEqual([]);
    expect(alertsOf({ ...run, verifyMismatch: 2 }, calm).map((a) => a.title)).toEqual([
      '2 saved runs do not replay to their records',
    ]);
  });
  it('a run that cannot be verified is a warning, the previous one alone', () => {
    const calm = { ...venue, accounts: [] };
    const previous = { runId: '7f3a0142-0000', verification: 'unverifiable', reason: 'build' };
    expect(alertsOf({ ...run, verifyUnverifiable: 23 } as Run, calm)).toEqual([]);
    expect(alertsOf({ ...run, previous }, calm)).toMatchObject([
      {
        bad: false,
        title: 'The previous run, 7f3a0142, cannot be verified',
        why: 'It was recorded by another build. Its results are not final.',
      },
    ]);
  });
  it('saved actors that no run uses are a warning that leads to them (N236)', () => {
    const calm = { ...venue, accounts: [] };
    const has = {
      id: 10_001,
      name: 'mm-spot-2',
      family: 'marketMaker',
      kind: 'Linear',
      book: 'XYZ spot',
      params: [],
      entry: 'mm-spot-2',
    } as const;
    const said = (rosterProblem: RosterProblem) =>
      alertsOf(run, { ...calm, actors: [has], rosterProblem });
    expect(said({ reason: 'the file of the saved actors is damaged', file: true })).toEqual([
      {
        bad: false,
        title: 'This run has the factory actors, not the saved ones',
        why: 'The file of the saved actors is damaged. Save a change in Actors, or go back to factory settings.',
        href: '#actors',
        go: 'Open actors',
      },
    ]);
    expect(said({ reason: 'more than 7 active makers' })[0]?.why).toBe(
      'No run will use the saved ones until this is fixed. More than 7 active makers.',
    );
    // The one at fault by both names, and where it is (N237).
    const actor = { id: 'mm-spot-2', name: 'qa-spot-dos', running: 'mm-spot-2' };
    const reason = 'name: another actor has it';
    expect(said({ reason, actor })).toMatchObject([
      {
        why: 'No run will use the saved ones until this is fixed. The problem is in qa-spot-dos, mm-spot-2 in this run. Name: another actor has it.',
        href: '#actors/10001',
        go: 'Open actor',
      },
    ]);
    // One this run does not have has no account to open.
    expect(said({ reason, actor: { id: 'x-9', name: 'x-9', running: null } })).toMatchObject([
      {
        why: 'No run will use the saved ones until this is fixed. The problem is in x-9. Name: another actor has it.',
        href: '#actors',
      },
    ]);
  });
  it('a history that stops is an error, and one that lacks something a warning', () => {
    const calm = { ...venue, accounts: [] };
    const said = (more: Partial<History>) =>
      alertsOf({ ...run, history: { ...recording, ...more } }, calm).map((a) => [
        a.bad,
        a.title,
        a.why.split('.')[0],
      ]);
    // Trades left out by rule are nobody's to repair.
    expect(said({ skipped: '7', restartStreak: '1' } as Partial<History>)).toEqual([]);
    const failed = 'history store: database or disk is full';
    expect(said({ state: 'failed', failed, dropped: '3' })).toEqual([
      [true, 'The history is not being recorded', 'Database or disk is full'],
    ]);
    // Not behind the accounts in default, of which only the first are shown.
    const stopped = { ...run, history: { ...recording, state: 'failed', failed } as const };
    expect(alertsOf(stopped, venue).map((a) => a.title)).toEqual([
      'The history is not being recorded',
      'mm-perp-1 is in default',
    ]);
    const behind = 'The writer fell behind in this run';
    expect(said({ dropped: '1204', accountDropped: '1' })).toEqual([
      [false, '1,204 market releases are missing from the history', behind],
      [false, '1 account batch is missing from the history', behind],
    ]);
    expect(said({ state: 'warning', restartStreak: '3' })).toEqual([
      [
        false,
        '3 runs in a row began before the end of the history',
        'Each one hides what was recorded after its start',
      ],
    ]);
  });
});
