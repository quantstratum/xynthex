// @vitest-environment jsdom
// The XM8-03 review's UI tests: the chain's render count and strike
// window, the route on Close, the public status polling, the Starting
// hold, the Portfolio's bulk actions and export, the chain ticket, the
// connection's quick retry, and the first mark's forward.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import {
  act,
  cleanup,
  fireEvent,
  render,
  renderHook,
  screen,
  within,
} from '@testing-library/react';
import { useEffect } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const calls = vi.hoisted(() => ({ published: [] as string[] }));
vi.mock('../src/units', async (orig) => {
  const real = await orig<typeof import('../src/units')>();
  return {
    ...real,
    showPublished: (v: Parameters<typeof real.showPublished>[0], dp: number) => {
      calls.published.push(v);
      return real.showPublished(v, dp);
    },
  };
});

import { Connection } from '../src/client/connection';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import { nextPollDelay, type StatusRead } from '../src/client/status';
import { App } from '../src/ui/App';
import { usePublicStatus, useReconnectOnStart, useStartingHold } from '../src/ui/hooks';
import { OptionsChain } from '../src/ui/OptionsChain';
import { Portfolio } from '../src/ui/Portfolio';
import { fillsCsv } from '../src/ui/RunStates';
import { TicketPanel } from '../src/ui/Trading';
import {
  CHAIN_PREFS_KEY,
  DEFAULT_CHAIN_PREFS,
  readChainPrefs,
  writeChainPrefs,
} from '../src/ui/chainPrefs';
import { definition, FakeNet, FakeTimers, released, type FakeSocket } from './fake';

afterEach(cleanup);
beforeEach(() => {
  calls.published.length = 0;
  localStorage.clear();
});

const EXPIRY = '1806048000000000000';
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
let defs = 0;
const opt = (id: number, strike: number, pc: 'Call' | 'Put', extra: object = {}) =>
  definition(id, `XYZ-20270326-${String(strike)}-${pc[0] ?? ''}`, 'Option', (defs += 1), {
    expiry: EXPIRY,
    strike: String(strike),
    putCall: pc,
    ...extra,
  });

let feed = 1;
const rel = () => released((feed += 1));

function setup(strikes: readonly number[], forward = '1000') {
  feed = 1;
  defs = 0;
  const net = new FakeNet();
  const timers = new FakeTimers();
  const options = { url: 'u', token: 't', socket: net.factory, timers };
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
  strikes.forEach((k, n) => {
    ms.emit(opt(100 + 2 * n, k, 'Call'));
    ms.emit(opt(101 + 2 * n, k, 'Put'));
  });
  ms.emit({
    type: 'refSnapshot',
    ...rel(),
    refSeq: '1',
    index: { eventT: '1', value: forward, stale: false },
    forwards: [{ expiry: EXPIRY, eventT: '1', value: forward }],
    fixings: [],
  });
  if (market.store.forward(BigInt(EXPIRY)) === null)
    throw new Error(`no forward: ${JSON.stringify(ms.sent)}`);
  orders.start();
  const os = net.last();
  os.open();
  os.emit(welcome);
  return { net, timers, market, orders, ms, os };
}

/** An empty book for `id`: its stream is live from instSeq 1, so its marks are kept. */
const book = (s: FakeSocket, id: number) => {
  s.emit({
    type: 'bookSnapshot',
    ...rel(),
    instrument: id,
    instSeq: '1',
    part: 0,
    lastPart: true,
    levels: [],
  });
};

const mark = (s: FakeSocket, id: number, value: string, seq: number) => {
  s.emit({ type: 'mark', ...rel(), instrument: id, instSeq: String(seq), eventT: '2', value });
};

const chain = (c: ReturnType<typeof setup>) => (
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
);

const STRIKES = Array.from({ length: 30 }, (_, n) => 700 + 25 * n);
/** A cell's text, less the forward line's chip that floats over a strike cell's edge (QA 68). */
const ownText = (td: HTMLElement) => {
  const copy = td.cloneNode(true) as HTMLElement;
  copy.querySelector('[data-testid="forward-line"]')?.remove();
  return copy.textContent.trim();
};
/** The strike cells shown: whole numbers, the ATM one with its pill. */
const strikeCells = () =>
  screen.getAllByRole('cell').filter((td) => /^[\d,]+\s*(ATM)?$/.test(ownText(td)));

describe('the chain renders one row per mark', () => {
  it('a mark re-renders the strike row of its contract only', () => {
    const c = setup(STRIKES);
    render(chain(c));
    act(() => {
      book(c.ms, 124);
    });
    calls.published.length = 0;
    act(() => {
      mark(c.ms, 100 + 2 * 12, '12.5', 2);
    });
    // Each strike row formats its strike once per render: only 1000's row ran.
    const strikes = calls.published.filter((v) => STRIKES.map(String).includes(v));
    expect(strikes).toEqual(['1000']);
  });
});

describe('the strike window', () => {
  it('ATM ±6 shows 13 strikes (the ATM and six each side); All strikes shows every one', () => {
    const c = setup(STRIKES);
    render(chain(c));
    expect(strikeCells().length).toBe(13);
    fireEvent.change(screen.getByLabelText('Strikes'), { target: { value: '2' } });
    expect(strikeCells().length).toBe(30);
  });
});

describe('the Chain keeps its columns and strike window', () => {
  const header = () => strikeCells().length;
  const ticked = () =>
    ['Delta', 'Gamma', 'Theta', 'Vega', 'IV', 'Position'].filter(
      (n) => screen.getByRole<HTMLInputElement>('checkbox', { name: n }).checked,
    );

  it('across leaving the view and coming back (unmount, mount)', () => {
    const c = setup(STRIKES);
    const view = render(chain(c));
    fireEvent.click(screen.getByRole('checkbox', { name: 'Gamma' }));
    fireEvent.click(screen.getByRole('checkbox', { name: 'Theta' }));
    fireEvent.change(screen.getByLabelText('Strikes'), { target: { value: '2' } });
    view.unmount();
    render(chain(c));
    expect(ticked()).toEqual(['Delta', 'Vega', 'IV', 'Position']);
    expect(header()).toBe(30);
    expect(screen.getByLabelText<HTMLSelectElement>('Strikes').value).toBe('2');
  });

  it('across a reload: a new client reads them from storage', () => {
    const c = setup(STRIKES);
    render(chain(c));
    fireEvent.click(screen.getByRole('checkbox', { name: 'Vega' }));
    fireEvent.change(screen.getByLabelText('Strikes'), { target: { value: '1' } });
    cleanup();
    const fresh = setup(STRIKES);
    render(chain(fresh));
    expect(ticked()).toEqual(['Delta', 'Gamma', 'Theta', 'IV', 'Position']);
    expect(screen.getByLabelText<HTMLSelectElement>('Strikes').value).toBe('1');
  });

  it('a corrupt value falls back to the defaults; each field is checked on its own', () => {
    const c = setup(STRIKES);
    for (const bad of ['{not json', '[]', 'null', '{"columns":"delta","window":"nine"}']) {
      localStorage.setItem(CHAIN_PREFS_KEY, bad);
      render(chain(c));
      expect(ticked()).toEqual(['Delta', 'Gamma', 'Theta', 'Vega', 'IV', 'Position']);
      expect(header()).toBe(13);
      cleanup();
    }
    // A column from a newer build is dropped; the window it came with stays.
    localStorage.setItem(CHAIN_PREFS_KEY, '{"columns":["delta","rho"],"window":"all"}');
    render(chain(c));
    expect(ticked()).toEqual(['Delta']);
    expect(header()).toBe(30);
    cleanup();
    // A window this build does not know is the default one; the columns stay.
    localStorage.setItem(CHAIN_PREFS_KEY, '{"columns":["iv"],"window":"atm99"}');
    render(chain(c));
    expect(ticked()).toEqual(['IV']);
    expect(header()).toBe(13);
    expect(readChainPrefs(null)).toEqual(DEFAULT_CHAIN_PREFS);
    // A stored order or a duplicate is read in the screen's order, once each.
    expect(
      readChainPrefs({ getItem: () => '{"columns":["iv","delta","iv"],"window":"atm10"}' }),
    ).toEqual({ columns: ['delta', 'iv'], window: 'atm10' });
  });

  it('the window is stored by its id, not its place in the list', () => {
    const c = setup(STRIKES);
    render(chain(c));
    fireEvent.change(screen.getByLabelText('Strikes'), { target: { value: '2' } });
    expect(JSON.parse(localStorage.getItem(CHAIN_PREFS_KEY) ?? '{}')).toMatchObject({
      window: 'all',
    });
  });

  it('a storage that throws on read or write: the defaults, and the toggles still work', () => {
    const fail = () => {
      throw new DOMException('denied', 'SecurityError');
    };
    expect(readChainPrefs({ getItem: fail })).toEqual(DEFAULT_CHAIN_PREFS);
    expect(() => {
      writeChainPrefs({ setItem: fail }, DEFAULT_CHAIN_PREFS);
    }).not.toThrow();
    const get = vi.spyOn(Storage.prototype, 'getItem').mockImplementation(fail);
    const set = vi.spyOn(Storage.prototype, 'setItem').mockImplementation(fail);
    try {
      render(chain(setup(STRIKES)));
      expect(header()).toBe(13);
      fireEvent.click(screen.getByRole('checkbox', { name: 'Gamma' }));
      fireEvent.change(screen.getByLabelText('Strikes'), { target: { value: '2' } });
      expect(ticked()).not.toContain('Gamma');
      expect(header()).toBe(30);
    } finally {
      get.mockRestore();
      set.mockRestore();
    }
  });
});

describe('the Chain before the definitions are in', () => {
  const bare = () => {
    const net = new FakeNet();
    const options = { url: 'u', token: 't', socket: net.factory, timers: new FakeTimers() };
    const market = new MarketClient(options);
    const orders = new OrdersClient(options);
    market.start();
    const ms = net.last();
    ms.open();
    ms.emit(welcome);
    market.watch('all');
    return { market, orders, ms };
  };
  const view = (c: ReturnType<typeof bare>) => (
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
  );

  it('says it is loading, in its main landmark, until they are live; then "No options listed"', () => {
    const c = bare();
    render(view(c));
    const main = screen.getByRole('main', { name: 'options chain' });
    expect(within(main).getByText('Loading the instruments…')).toBeTruthy();
    expect(screen.queryByText('No options listed in this run.')).toBeNull();
    const sub = (c.ms.sent as { type: string; id: number }[]).find((m) => m.type === 'subscribe');
    act(() => {
      c.ms.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
      c.ms.emit({ type: 'definitionsEnd', id: sub?.id ?? 0, defSeq: '1' });
    });
    expect(screen.getByText('No options listed in this run.')).toBeTruthy();
    expect(screen.queryByText('Loading the instruments…')).toBeNull();
  });
});

describe('the strike window sits with the expiries, on a row that wraps', () => {
  it('the select and its label are one group; the row wraps rather than clip', () => {
    const c = setup(STRIKES);
    render(chain(c));
    const select = screen.getByLabelText('Strikes');
    const group = screen.getByRole('group', { name: 'expiry' });
    expect(group.contains(select)).toBe(true);
    // The label and the select wrap as one item.
    expect(select.closest('label, span')?.parentElement?.querySelector('label')?.textContent).toBe(
      'Strikes',
    );
    const css = readFileSync(join(process.cwd(), 'src/ui/OptionsChain.module.css'), 'utf8');
    expect(css).toMatch(/\.expiries \{[^}]*flex-wrap: wrap/);
  });
});

describe('the first mark keeps the forward of its moment', () => {
  it('a later forward does not move the run open reference', () => {
    const c = setup([1000]);
    book(c.ms, 100);
    mark(c.ms, 100, '12.5', 2);
    c.ms.emit({
      type: 'optionForward',
      ...rel(),
      refSeq: '2',
      expiry: EXPIRY,
      eventT: '3',
      value: '1010',
    });
    mark(c.ms, 100, '13', 3);
    expect(c.market.store.firstMark(100)).toMatchObject({ value: '12.5', forward: '1000' });
  });
});

/** An order report's common fields. */
const report = (type: string, acctSeq: number, extra: object) => ({
  type,
  acctSeq: String(acctSeq),
  seq: String(acctSeq),
  index: 0,
  t: String(acctSeq * 1000),
  session: 3,
  replayed: false,
  orderId: '9',
  clOrdId: '1',
  instrument: 42,
  side: 'buy',
  cumQty: '0',
  cumCash: '0',
  leaves: '2',
  status: 'new',
  ...extra,
});

/** A perpetual 42 with a two sided book, an open session, a long position and one resting order. */
function account() {
  const c = setup([]);
  c.ms.emit(definition(42, 'XYZ-PERP', 'Perpetual', (defs += 1)));
  c.ms.emit({
    type: 'bookSnapshot',
    ...rel(),
    instrument: 42,
    instSeq: '1',
    part: 0,
    lastPart: true,
    levels: [
      { side: 'bid', price: '2000', qty: '500' },
      { side: 'ask', price: '2001', qty: '500' },
    ],
  });
  c.orders.openSession('on');
  c.os.emit(sessionInfo);
  c.os.emit({
    type: 'accountSnapshot',
    id: 1,
    seq: '0',
    t: '1',
    orders: [
      {
        orderId: '77',
        clOrdId: '5',
        session: 3,
        instrument: 42,
        side: 'buy',
        price: '1990',
        leaves: '100',
        cumQty: '0',
        status: 'new',
      },
    ],
    positions: [{ instrument: 42, lots: '200' }],
    collateral: null,
    liquidation: null,
  });
  c.os.emit(
    report('fill', 1, {
      orderId: '78',
      clOrdId: '6',
      tradeId: '501',
      liquidity: 'maker',
      price: '2000',
      qty: '200',
      leaves: '0',
      status: 'filled',
    }),
  );
  return c;
}

const sentOf = (s: FakeSocket, type: string) =>
  (s.sent as { type: string }[]).filter((m) => m.type === type);

describe('the Portfolio and the previous run (XM8-21)', () => {
  it("shows the previous run's verification, from runStatus", () => {
    const c = account();
    c.ms.emit({
      type: 'runStatus',
      k: '1',
      lagNs: '0',
      lateCount: '0',
      sealed: false,
      previous: { runId: '7f3a0142-aaaa-bbbb-cccc-000000000000', verification: 'verifying' },
    });
    render(<Portfolio market={c.market} orders={c.orders} phase="live" onClose={() => {}} />);
    expect(screen.getByText('Run 7f3a·0142 verifying: its results are provisional')).toBeTruthy();
  });

  it('labels the fills export provisional', () => {
    const c = account();
    render(<Portfolio market={c.market} orders={c.orders} phase="live" onClose={() => {}} />);
    const button = screen.getByRole('button', { name: 'Export CSV' });
    const note = document.getElementById(button.getAttribute('aria-describedby') ?? '');
    expect(note?.textContent).toMatch(
      /^Provisional: this run's results are verified after it ends$/,
    );
  });
});

describe('the Portfolio bulk actions and export', () => {
  it('Close all asks, then sends one IOC per position', () => {
    const c = account();
    render(<Portfolio market={c.market} orders={c.orders} phase="live" onClose={() => {}} />);
    fireEvent.click(screen.getByRole('button', { name: 'Close all' }));
    const bar = screen.getByRole('alertdialog', { name: 'Close all' });
    // The safe answer has the focus: Enter keeps.
    expect(document.activeElement?.textContent).toBe('Keep');
    expect(sentOf(c.os, 'newOrder')).toHaveLength(0);
    fireEvent.click(within(bar).getByRole('button', { name: 'Close all' }));
    const sent = sentOf(c.os, 'newOrder');
    expect(sent).toHaveLength(1);
    expect(sent[0]).toMatchObject({ side: 'sell', qty: '200', ordType: 'market', tif: 'ioc' });
  });

  it("Cancel all asks, then sends one mass cancel for the session's own orders (issue #22)", () => {
    const c = account();
    render(<Portfolio market={c.market} orders={c.orders} phase="live" onClose={() => {}} />);
    fireEvent.click(screen.getByRole('button', { name: 'Cancel all 1' }));
    const bar = screen.getByRole('alertdialog', { name: 'Cancel all' });
    expect(document.activeElement?.textContent).toBe('Keep');
    fireEvent.click(within(bar).getByRole('button', { name: 'Cancel all' }));
    expect(sentOf(c.os, 'massCancel')).toEqual([
      { type: 'massCancel', reqId: expect.any(String) as string },
    ]);
    expect(sentOf(c.os, 'cancelOrder')).toEqual([]);
  });

  it('the CSV has a header and one exact row per fill (prices at the tick)', () => {
    const c = account();
    const lines = fillsCsv(c.orders, c.market.store).trim().split('\n');
    expect(lines).toEqual([
      'acct_seq,sim_time,instrument,side,price,qty,recovered,liquidity,trade_id,order_id,cash,fee',
      '1,1970-01-01 00:00:00.000,XYZ-PERP,buy,1000.0,2.00,no,maker,501,78,,',
    ]);
  });
});

describe('the Close from the Portfolio goes back to Trade in one history entry', () => {
  it('the hash loses v=portfolio and one entry is pushed', () => {
    const c = account();
    history.replaceState(null, '', '#i=42&v=portfolio');
    render(<App market={c.market} orders={c.orders} />);
    const before = history.length;
    const positions = screen.getAllByRole('region', { name: 'positions' })[0] as HTMLElement;
    fireEvent.click(
      within(positions).getAllByText('Close', { selector: 'button' })[0] as HTMLElement,
    );
    expect(location.hash).toBe('#s=XYZ-PERP');
    expect(history.length).toBe(before + 1);
  });
});

describe('a prefill is one event: never re-applied on a remount, never to another instrument', () => {
  const go = (hash: string) => {
    act(() => {
      history.replaceState(null, '', hash);
      window.dispatchEvent(new HashChangeEvent('hashchange'));
    });
  };
  const ticket = () => screen.getAllByRole('form', { name: 'order ticket' })[0] as HTMLElement;
  const field = (label: string) => within(ticket()).getByLabelText<HTMLInputElement>(label);
  const twoInstruments = () => {
    const c = account();
    c.ms.emit(definition(43, 'XYZ-USDC', 'Spot', (defs += 1)));
    history.replaceState(null, '', '#i=42');
    render(<App market={c.market} orders={c.orders} />);
    return c;
  };

  it('Close, reset by hand, away and back: the ticket stays as the user left it', () => {
    twoInstruments();
    const positions = screen.getAllByRole('region', { name: 'positions' })[0] as HTMLElement;
    fireEvent.click(
      within(positions).getAllByText('Close', { selector: 'button' })[0] as HTMLElement,
    );
    expect(field('quantity').value).toBe('2.00');
    expect(within(ticket()).getByText('Market').getAttribute('aria-pressed')).toBe('true');
    // The user resets it.
    fireEvent.click(within(ticket()).getByText('Limit'));
    fireEvent.click(within(ticket()).getByText('Buy / Long'));
    fireEvent.change(field('quantity'), { target: { value: '' } });
    go('#i=43');
    go('#i=42');
    expect(field('quantity').value).toBe('');
    expect(within(ticket()).getByText('Limit').getAttribute('aria-pressed')).toBe('true');
    expect(within(ticket()).getByText('Buy / Long').getAttribute('aria-pressed')).toBe('true');
  });

  it('a ladder price: applied once, not again after away and back, and never on the other instrument', () => {
    twoInstruments();
    const book = screen.getAllByRole('region', { name: 'order book' })[0] as HTMLElement;
    fireEvent.click(
      within(book).getAllByRole('button', { name: /use this price/ })[0] as HTMLElement,
    );
    expect(field('price').value).not.toBe('');
    fireEvent.change(field('price'), { target: { value: '' } });
    go('#i=43');
    expect(field('price').value).toBe('');
    go('#i=42');
    expect(field('price').value).toBe('');
  });

  it("a prefill for one instrument leaves the next instrument's ticket untouched", () => {
    twoInstruments();
    const book = screen.getAllByRole('region', { name: 'order book' })[0] as HTMLElement;
    fireEvent.click(
      within(book).getAllByRole('button', { name: /use this price/ })[0] as HTMLElement,
    );
    go('#i=43');
    expect(field('price').value).toBe('');
    expect(field('quantity').value).toBe('');
  });
});

describe('the option ticket', () => {
  const option = (contractSize: string) => {
    const c = setup([1000]);
    c.ms.emit(opt(100, 1000, 'Call', { contractSize }));
    return c;
  };

  it('the premium counts the contract size', () => {
    const c = option('10');
    c.orders.openSession('on');
    c.os.emit(sessionInfo);
    render(
      <TicketPanel orders={c.orders} instrument={c.market.store.instrument(100)} variant="chain" />,
    );
    fireEvent.change(screen.getByLabelText('price'), { target: { value: '50' } });
    fireEvent.change(screen.getByLabelText('quantity'), { target: { value: '1' } });
    const row = screen.getByText('Premium').parentElement;
    expect(row?.textContent).toContain('500.00');
  });

  it('the chain ticket keeps the COD choice beside Open, until the session opens', () => {
    const c = option('1');
    render(
      <TicketPanel orders={c.orders} instrument={c.market.store.instrument(100)} variant="chain" />,
    );
    expect(screen.getByText(/^Cancel on disconnect/)).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Open order session' })).toBeTruthy();
    expect(screen.queryByLabelText('quantity, percent of the max size')).toBeNull();
    act(() => {
      c.orders.openSession('on');
      c.os.emit(sessionInfo);
    });
    expect(screen.queryByRole('button', { name: 'Open order session' })).toBeNull();
  });
});

describe('the public status polling lifecycle', () => {
  it('polls one read at a time, backs off, stops on fatal and on unmount', async () => {
    vi.useFakeTimers();
    const answers: StatusRead[] = [
      { kind: 'retry' },
      { kind: 'ok', status: { phase: 'starting', runId: 'r', sealed: false } },
      { kind: 'fatal' },
    ];
    const read = vi.fn(() => Promise.resolve(answers.shift() ?? { kind: 'retry' as const }));
    const { result, unmount } = renderHook(() => usePublicStatus(true, 1_000, read));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(read).toHaveBeenCalledTimes(1);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1_000);
    });
    expect(read).toHaveBeenCalledTimes(2);
    expect(result.current?.phase).toBe('starting');
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1_000);
    });
    expect(read).toHaveBeenCalledTimes(3);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(60_000);
    });
    expect(read).toHaveBeenCalledTimes(3);
    unmount();
    vi.useRealTimers();
  });
});

describe('the status poll slows down through a seal', () => {
  it('a 30 min seal: about one read in 15 s, not every 2 s; the next run is read within 5 s of its welcome', async () => {
    vi.useFakeTimers();
    let phase: 'sealing' | 'starting' = 'sealing';
    const read = vi.fn(() =>
      Promise.resolve({ kind: 'ok' as const, status: { phase, runId: 'r1', sealed: true } }),
    );
    const { result, rerender, unmount } = renderHook(
      ({ run }: { run: string }) => usePublicStatus(true, 2_000, read, run),
      { initialProps: { run: 'r1' } },
    );
    await act(async () => {
      await vi.advanceTimersByTimeAsync(30 * 60_000);
    });
    // 2, 4, 8, then every 15 s: about 122 reads, against 900 at 2 s.
    expect(read.mock.calls.length).toBeGreaterThan(110);
    expect(read.mock.calls.length).toBeLessThan(130);
    // The next run starts: its welcome brings a new run id.
    phase = 'starting';
    const before = read.mock.calls.length;
    rerender({ run: 'r2' });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(5_000);
    });
    expect(read.mock.calls.length).toBeGreaterThan(before);
    expect(result.current?.phase).toBe('starting');
    // Starting: back to the 2 s base.
    const fast = read.mock.calls.length;
    await act(async () => {
      await vi.advanceTimersByTimeAsync(10_000);
    });
    expect(read.mock.calls.length - fast).toBe(5);
    unmount();
    vi.useRealTimers();
  });

  it('a seal seen on the status, then starting without a new run id: back to 2 s after one slow wait', () => {
    expect(
      nextPollDelay(30_000, {
        kind: 'ok',
        status: { phase: 'starting', runId: 'r', sealed: false },
      }),
    ).toBe(2_000);
    expect(
      nextPollDelay(2_000, { kind: 'ok', status: { phase: 'sealing', runId: 'r', sealed: true } }),
    ).toBe(4_000);
    expect(
      nextPollDelay(8_000, { kind: 'ok', status: { phase: 'sealing', runId: 'r', sealed: true } }),
    ).toBe(15_000);
    expect(
      nextPollDelay(15_000, { kind: 'ok', status: { phase: 'sealing', runId: 'r', sealed: true } }),
    ).toBe(15_000);
    // A failure still backs off to 30 s.
    expect(nextPollDelay(16_000, { kind: 'retry' })).toBe(30_000);
    expect(
      nextPollDelay(null, { kind: 'ok', status: { phase: 'live', runId: 'r', sealed: false } }),
    ).toBe(2_000);
  });

  it('a starting or live status while the stream is down reconnects at once, once per answer', () => {
    const retry = vi.fn();
    type P = 'sealing' | 'starting' | 'live' | null;
    const { rerender } = renderHook(
      ({ phase, down }: { phase: P; down: boolean }) => {
        useReconnectOnStart(phase, down, retry);
      },
      { initialProps: { phase: 'sealing' as P, down: true } },
    );
    expect(retry).not.toHaveBeenCalled();
    rerender({ phase: 'starting', down: true });
    expect(retry).toHaveBeenCalledTimes(1);
    rerender({ phase: 'starting', down: true });
    expect(retry).toHaveBeenCalledTimes(1);
    // Connected: nothing to hurry.
    rerender({ phase: 'live', down: false });
    expect(retry).toHaveBeenCalledTimes(1);
    // An outage: the status reads fail (unknown), then the gateway is back
    // and says live: reconnect at once, every time.
    rerender({ phase: null, down: true });
    rerender({ phase: 'live', down: true });
    expect(retry).toHaveBeenCalledTimes(2);
    rerender({ phase: 'live', down: false });
    rerender({ phase: null, down: true });
    rerender({ phase: 'live', down: true });
    expect(retry).toHaveBeenCalledTimes(3);
    // The next seal ending does hurry it.
    rerender({ phase: 'sealing', down: true });
    rerender({ phase: 'starting', down: true });
    expect(retry).toHaveBeenCalledTimes(4);
  });
});

describe('a refused status read stops polling across restarts', () => {
  it('a 404, then active flips again and again: still one read; a new run tries again', async () => {
    vi.useFakeTimers();
    const read = vi.fn(() => Promise.resolve({ kind: 'fatal' as const }));
    const { rerender, unmount } = renderHook(
      ({ on, run }: { on: boolean; run: string }) => usePublicStatus(on, 1_000, read, run),
      { initialProps: { on: true, run: 'r1' } },
    );
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    for (const on of [false, true, false, true, false, true]) {
      rerender({ on, run: 'r1' });
      await act(async () => {
        await vi.advanceTimersByTimeAsync(5_000);
      });
    }
    expect(read).toHaveBeenCalledTimes(1);
    rerender({ on: true, run: 'r2' });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(read).toHaveBeenCalledTimes(2);
    unmount();
    vi.useRealTimers();
  });

  it('a restart while a read is pending joins it: one read at a time', async () => {
    vi.useFakeTimers();
    let answer: (r: StatusRead) => void = () => {};
    const read = vi.fn(
      () =>
        new Promise<StatusRead>((resolve) => {
          answer = resolve;
        }),
    );
    const { result, rerender, unmount } = renderHook(
      ({ on }: { on: boolean }) => usePublicStatus(on, 1_000, read, 'r'),
      { initialProps: { on: true } },
    );
    expect(read).toHaveBeenCalledTimes(1);
    for (const on of [false, true, false, true]) rerender({ on });
    expect(read).toHaveBeenCalledTimes(1);
    await act(async () => {
      answer({ kind: 'ok', status: { phase: 'starting', runId: 'r', sealed: false } });
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(result.current?.phase).toBe('starting');
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1_000);
    });
    // The next read, once, from the one live effect.
    expect(read).toHaveBeenCalledTimes(2);
    unmount();
    vi.useRealTimers();
  });

  it('a restart waits only what is left of the backoff; a rejecting reader still backs off', async () => {
    vi.useFakeTimers();
    const read = vi.fn(() => Promise.reject(new Error('down')));
    const { rerender, unmount } = renderHook(
      ({ on }: { on: boolean }) => usePublicStatus(on, 1_000, read, 'r'),
      { initialProps: { on: true } },
    );
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(read).toHaveBeenCalledTimes(1);
    // 1 s backoff; 600 ms in, a restart: the read is due 400 ms later, not 1 s.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(600);
    });
    rerender({ on: false });
    rerender({ on: true });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(399);
    });
    expect(read).toHaveBeenCalledTimes(1);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1);
    });
    expect(read).toHaveBeenCalledTimes(2);
    unmount();
    vi.useRealTimers();
  });

  it('the backoff survives a restart: no read at once after a failed one', async () => {
    vi.useFakeTimers();
    const read = vi.fn(() => Promise.resolve({ kind: 'retry' as const }));
    const { rerender, unmount } = renderHook(
      ({ on }: { on: boolean }) => usePublicStatus(on, 1_000, read, 'r'),
      { initialProps: { on: true } },
    );
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(read).toHaveBeenCalledTimes(1);
    rerender({ on: false });
    rerender({ on: true });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(read).toHaveBeenCalledTimes(1);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1_000);
    });
    expect(read).toHaveBeenCalledTimes(2);
    unmount();
    vi.useRealTimers();
  });
});

describe('the Starting hold', () => {
  it('starting then live at once: held, never a frame of live, then released', () => {
    vi.useFakeTimers();
    let t = 0;
    const now = () => t;
    // What was committed (an effect sees each committed render), not
    // renders React threw away while it adjusted the state.
    const seen: boolean[] = [];
    const { rerender } = renderHook(
      ({ phase }: { phase: 'starting' | 'live' }) => {
        const h = useStartingHold(phase, now);
        useEffect(() => {
          seen.push(h);
        });
        return h;
      },
      { initialProps: { phase: 'starting' } },
    );
    t = 100;
    const from = seen.length;
    rerender({ phase: 'live' });
    expect(seen.slice(from)).toEqual([true]);
    t = 1_600;
    act(() => {
      vi.advanceTimersByTime(1_600);
    });
    expect(seen.at(-1)).toBe(false);
    // Once released it stays released: no flicker back.
    expect(seen.slice(seen.indexOf(false, from)).every((h) => !h)).toBe(true);
    vi.useRealTimers();
  });
});

describe('the connection', () => {
  it('Retry now during an attempt: the failure reconnects at once', () => {
    const net = new FakeNet();
    const timers = new FakeTimers();
    const conn = new Connection(
      { url: 'u', token: 't', socket: net.factory, timers },
      { onWelcome() {}, onMessage() {}, onState() {}, onFatal() {} },
    );
    conn.start();
    const first = net.last();
    conn.retryNow();
    first.drop();
    timers.advance(0);
    expect(net.sockets).toHaveLength(2);
  });

  it('a fatal refusal on the orders stream stops waiting for the next run', () => {
    const c = setup([]);
    c.os.emit({ type: 'error', id: null, reason: 'NotAuthorized' });
    expect(c.orders.account.awaitingRun()).toBe(false);
  });
});

describe('the compact rail keeps its icons', () => {
  it('PREFS opens a labelled dialog and the focus moves into it', async () => {
    const { NavRail } = await import('../src/ui/Shell');
    render(<NavRail view="trade" onView={() => {}} />);
    const button = screen.getByRole('button', { name: 'Prefs' });
    expect(button.getAttribute('aria-haspopup')).toBe('dialog');
    fireEvent.click(button);
    const dialog = screen.getByRole('dialog', { name: 'preferences' });
    expect(dialog.getAttribute('aria-modal')).toBeNull();
    expect(dialog.contains(document.activeElement)).toBe(true);
  });

  it('only the label is hidden at 1280 px, never the icon', async () => {
    const { readFileSync } = await import('node:fs');
    const css = readFileSync(`${process.cwd()}/src/ui/App.module.css`, 'utf8');
    expect(css).toContain('.navItem > .navLabel {');
    expect(css).not.toMatch(/\.navItem > span\s*\{/);
    const { NavRail } = await import('../src/ui/Shell');
    render(<NavRail view="trade" onView={() => {}} />);
    const trade = screen.getByRole('button', { name: 'Trade' });
    const spans = [...trade.querySelectorAll(':scope > span')];
    const icon = spans.find((s) => s.getAttribute('aria-hidden') === 'true');
    const label = spans.find((s) => s.textContent === 'Trade');
    expect(icon).toBeDefined();
    expect(icon?.className).not.toContain('navLabel');
    expect(label?.className).toContain('navLabel');
    // Every rail item, Prefs included: the label is the hidden part.
    for (const name of ['Trade', 'Chain', 'Acct', 'Prefs']) {
      const text = screen.getByText(name, { selector: 'span' });
      expect(text.className).toContain('navLabel');
    }
  });

  it('the run pill: the live region holds the phase, the countdown is outside it', async () => {
    const { RunStatePill } = await import('../src/ui/Shell');
    render(
      <RunStatePill
        phase="live"
        runId="7f3a0142"
        endWall={BigInt(Date.now() + 600_000) * 1_000_000n}
      />,
    );
    const status = screen.getByRole('status', { name: 'run live' });
    const left = screen.getByLabelText('wall time left in the run');
    expect(status.contains(left)).toBe(false);
  });
});

describe('the indicator chips cannot be scrolled out of view', () => {
  it('the group clips its overflow instead of hiding it (no scroll container)', async () => {
    const { readFileSync } = await import('node:fs');
    const css = readFileSync(`${process.cwd()}/src/ui/chart/CandleChart.module.css`, 'utf8');
    const rule = /\.toolbar > \.studyChips \{([^}]*)\}/.exec(css)?.[1] ?? '';
    expect(rule).toContain('overflow: clip;');
    expect(rule).not.toContain('overflow: hidden');
  });
});

describe('a link to an instrument this run does not list', () => {
  it('says so once the definitions are in, with a way to the default; no empty ticket', () => {
    const c = account();
    history.replaceState(null, '', '#i=99999');
    render(<App market={c.market} orders={c.orders} />);
    // The app's own definitions subscription ends: the list is complete.
    const subs = (c.ms.sent as { type: string; id: number; scope: string }[]).filter(
      (m) => m.type === 'subscribe' && m.scope === 'definitions',
    );
    act(() => {
      c.ms.emit({ type: 'definitionsEnd', id: subs.at(-1)?.id ?? 0, defSeq: '0' });
    });
    const main = screen.getByRole('main', { name: 'trade' });
    expect(within(main).getByRole('heading', { level: 1 }).textContent).toBe(
      'Instrument 99999 is not in this run',
    );
    expect(screen.queryByRole('form', { name: 'order ticket' })).toBeNull();
    expect(screen.queryByText('No instrument')).toBeNull();
    // "Choose an instrument" opens the top bar's picker.
    fireEvent.click(screen.getByRole('button', { name: 'Choose an instrument' }));
    expect(screen.getByRole('dialog', { name: 'instruments' })).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Go to XYZ-PERP' }));
    expect(location.hash).toBe('#s=XYZ-PERP');
    // The card went with the focused button: the focus is on the ticket,
    // the skip link's target, not dropped to the page.
    expect(document.activeElement?.id).toBe('order-ticket');
    expect(screen.queryByText(/is not in this run/)).toBeNull();
    expect(screen.getAllByRole('form', { name: 'order ticket' }).length).toBeGreaterThan(0);
  });

  it('"Go to" with no order ticket (no account): the Trade heading, and the intent ends there', () => {
    const net = new FakeNet();
    const options = { url: 'u', token: 't', socket: net.factory, timers: new FakeTimers() };
    const market = new MarketClient(options);
    const orders = new OrdersClient(options);
    market.start();
    const ms = net.last();
    ms.open();
    ms.emit(welcome);
    ms.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
    history.replaceState(null, '', '#i=99999');
    render(<App market={market} orders={orders} />);
    const subs = (ms.sent as { type: string; id: number; scope: string }[]).filter(
      (m) => m.type === 'subscribe' && m.scope === 'definitions',
    );
    act(() => {
      ms.emit({ type: 'definitionsEnd', id: subs.at(-1)?.id ?? 0, defSeq: '0' });
    });
    fireEvent.click(screen.getByRole('button', { name: 'Go to XYZ-PERP' }));
    expect(location.hash).toBe('#s=XYZ-PERP');
    expect(document.getElementById('order-ticket')).toBeNull();
    expect(document.activeElement?.textContent).toBe('Trade');
    expect(document.activeElement?.tagName).toBe('H1');
    // Later the user is elsewhere and an order session opens: the focus stays.
    const elsewhere = screen.getByRole('button', { name: /choose instrument/ });
    elsewhere.focus();
    orders.start();
    const os = net.last();
    act(() => {
      os.open();
      os.emit(welcome);
    });
    expect(document.activeElement).toBe(elsewhere);
  });

  it('before the definitions are in, it is loading, not "No instrument"', () => {
    const net = new FakeNet();
    const options = { url: 'u', token: 't', socket: net.factory, timers: new FakeTimers() };
    const market = new MarketClient(options);
    const orders = new OrdersClient(options);
    market.start();
    const ms = net.last();
    ms.open();
    ms.emit(welcome);
    history.replaceState(null, '', '#i=99999');
    render(<App market={market} orders={orders} />);
    expect(screen.queryByText(/is not in this run/)).toBeNull();
    expect(screen.queryByText('No instrument')).toBeNull();
    expect(screen.getAllByText('Loading the instruments…').length).toBeGreaterThan(0);
  });
});

describe('landmarks, headings and the skip link on the three screens', () => {
  it('Trade: a main, an h1, panel headings, and "Skip to order ticket" first', () => {
    const c = account();
    history.replaceState(null, '', '#i=42');
    const { container } = render(<App market={c.market} orders={c.orders} />);
    const main = screen.getByRole('main', { name: 'trade' });
    expect(within(main).getByRole('heading', { level: 1 }).textContent).toBe('Trade');
    expect(
      within(main)
        .getAllByRole('heading', { level: 2 })
        .map((h) => h.textContent),
    ).toEqual(['Chart', 'Account', 'Order book', 'Trade tape', 'Order ticket', 'Margin & risk']);
    // The skip link is the first focusable element, and it moves the focus to the ticket.
    const first = container.querySelector('a[href], button, input, select, [tabindex="0"]');
    expect(first?.textContent).toBe('Skip to order ticket');
    fireEvent.click(first as HTMLElement);
    expect(document.activeElement?.id).toBe('order-ticket');
    expect(location.hash).toBe('#s=XYZ-PERP');
  });

  it('Chain and Portfolio: a named main with an h1, panel titles as h2', () => {
    const c = account();
    history.replaceState(null, '', '#i=42&v=portfolio');
    render(<App market={c.market} orders={c.orders} />);
    const p = screen.getByRole('main', { name: 'portfolio' });
    expect(within(p).getByRole('heading', { level: 1 }).textContent).toBe('Portfolio');
    // Each title reads with its count apart: "Positions, 1".
    expect(
      within(p)
        .getAllByRole('heading', { level: 2 })
        .map((h) => h.getAttribute('aria-label') ?? h.textContent),
    ).toContain('Positions, 1');
    expect(within(p).queryAllByRole('heading', { level: 3 })).toEqual([]);
    cleanup();
    const s = setup([1000, 1100]);
    render(chain(s));
    const ch = screen.getByRole('main', { name: 'options chain' });
    expect(within(ch).getByRole('heading', { level: 1 }).textContent).toBe('Options chain');
    // Each main section has its h2: the chain table, the chart (named for its
    // tab: IV smile, Skew or Greeks by strike) and term structure.
    const h2 = () =>
      within(ch)
        .getAllByRole('heading', { level: 2 })
        .map((h) => h.textContent);
    expect(h2()).toEqual(['Chain', 'IV smile', 'Term structure & forwards']);
    fireEvent.click(within(ch).getByRole('tab', { name: 'Skew' }));
    expect(h2()).toContain('Skew');
    fireEvent.click(within(ch).getByRole('tab', { name: 'Greeks by strike' }));
    expect(h2()).toContain('Greeks by strike');
    expect(within(ch).queryAllByRole('heading', { level: 3 })).toEqual([]);
  });
});

describe('one name per concept', () => {
  it('Portfolio spells out Unrealized PnL, Realized this run and Maintenance margin; short headers carry the full name', () => {
    const c = account();
    history.replaceState(null, '', '#i=42&v=portfolio');
    render(<App market={c.market} orders={c.orders} />);
    const p = screen.getByRole('main', { name: 'portfolio' });
    expect(within(p).getByText('Unrealized PnL')).toBeTruthy();
    expect(within(p).getByText('Maintenance margin')).toBeTruthy();
    expect(within(p).getByText('Realized this run')).toBeTruthy();
    expect(within(p).queryByText('rPnL this run')).toBeNull();
    expect(within(p).queryByText('Maintenance')).toBeNull();
    for (const th of within(p).getAllByText('uPnL', { selector: 'th' }))
      expect(th.getAttribute('title')).toMatch(/^Unrealized PnL/);
  });

  it('the rail keeps the design\'s "Acct" and names the screen it opens', async () => {
    const { NavRail } = await import('../src/ui/Shell');
    render(<NavRail view="trade" onView={() => {}} />);
    const acct = screen.getByRole('button', { name: 'Acct: Portfolio' });
    expect(acct.getAttribute('title')).toBe('Portfolio');
  });
});

describe('the Collateral note', () => {
  it('names the cash, and the XYZ as not collateral (QA 43)', () => {
    const c = account();
    act(() => {
      c.os.emit({
        type: 'collateral',
        seq: '5',
        t: '1',
        cash: '2000000000',
        xyz: '3500',
        equity: '2000000000',
        collateral: '2000000000',
        im: '0',
        mm: '0',
      });
    });
    render(<Portfolio market={c.market} orders={c.orders} phase="live" onClose={() => {}} />);
    const note = screen.getByTitle('2,000.00 USDC · 3.500 XYZ (not collateral)');
    expect(note.textContent).toBe('2,000.00 USDC · 3.500 XYZ (not collateral)');
  });
});
