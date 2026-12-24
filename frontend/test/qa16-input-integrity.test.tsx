// @vitest-environment jsdom
// QA round 16 on v1.0.8. 73: Add funds stripped what it could not read
// ("-5.5e3" became 553 USDC, "1.5" lots became 15, a pasted "1,000.50"
// became 100050) and enabled Deposit with the changed number. A numeric
// field now keeps its text exactly as entered and refuses what is not a
// number of its kind; no field of the app changes the magnitude of a value.
// 74: the chain's forward label keeps 2 to 3 px from the ATM pill, and its
// detail is reachable by hover (the label's own title) and without a
// pointer (the ATM strike cell's aria-describedby).
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { AuthUser } from '../src/client/auth';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import type { Instrument, MarketStore } from '../src/store/market';
import {
  parsePrice,
  parseQuantity,
  plainDecimal,
  publishedFromWire,
  UnitsError,
} from '../src/units';
import {
  AccountModal,
  BOT_COUNT_TEXT,
  botCount,
  MAX_MAKERS,
  MAX_TAKERS,
} from '../src/ui/AccountModal';
import * as depositModule from '../src/ui/deposit';
import {
  checkDeposit,
  LOTS_EMPTY_TEXT,
  stepAmount,
  USDC_EMPTY_TEXT,
  WHOLE_ONLY_TEXT,
} from '../src/ui/deposit';
import { CompactChain, OptionsChain } from '../src/ui/OptionsChain';
import { StopTab, stopTicket } from '../src/ui/StopTab';
import { TpSl, tpSlPriceOk, tpSlTickets } from '../src/ui/TpSl';
import { OpenOrders, TicketPanel, ticketProblems } from '../src/ui/Trading';
import { definition, FakeNet, FakeTimers, released, type FakeSocket } from './fake';

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});
beforeEach(() => {
  localStorage.clear();
});

const css = (f: string) => readFileSync(join(process.cwd(), 'src/ui', f), 'utf8');
const rule = (s: string, selector: string) =>
  new RegExp(`(?:^|\\n)${selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')} \\{([^}]*)\\}`).exec(
    s,
  )?.[1] ?? '';

/** What QA typed or pasted: none of them is a whole number. */
const NOT_WHOLE = ['-5.5e3', '1.5', '1,000.50', '-500', '1e5', ' 5', '５', '1 000'] as const;

describe('73: the deposit rule reads the text as typed', () => {
  it('no stripping helper is left in the deposit module', () => {
    expect('digitsOnly' in depositModule).toBe(false);
  });

  it('a field that is not a whole number is "Whole numbers only": nothing to send', () => {
    for (const text of NOT_WHOLE) {
      expect(checkDeposit(text, '0')).toMatchObject({ usdc: WHOLE_ONLY_TEXT, send: null });
      expect(checkDeposit('0', text)).toMatchObject({ lots: WHOLE_ONLY_TEXT, send: null });
    }
    // Empty keeps its own sentence; leading zeros are still the same number.
    expect(checkDeposit('', '0').usdc).toBe(USDC_EMPTY_TEXT);
    expect(checkDeposit('0', '').lots).toBe(LOTS_EMPTY_TEXT);
    expect(checkDeposit('007', '0').send).toEqual({ usdc: 7n, cash: 7_000_000n, base: 0n });
  });

  it('a step never replaces text that is not a whole number', () => {
    for (const text of NOT_WHOLE) {
      expect(stepAmount(text, 1n)).toBeNull();
      expect(stepAmount(text, -1000n)).toBeNull();
    }
    expect(stepAmount('', 1000n)).toBe('1000');
    expect(stepAmount('5', -1000n)).toBe('0');
    expect(stepAmount('007', 1n)).toBe('8');
  });
});

const Q = publishedFromWire('0.001');
const guest: AuthUser = {
  id: 'u1',
  accountId: 100027,
  senderCompId: 'ACC100027',
  kind: 'guest',
  email: null,
  displayName: null,
  role: 'retail',
  cancelOnDisconnect: true,
  isAdmin: false,
  expiresAt: null,
};

/** A fake auth service: what each endpoint was sent. */
function fakeAuth() {
  const calls: { url: string; body: unknown }[] = [];
  vi.stubGlobal(
    'fetch',
    vi.fn((url: string, init?: RequestInit) => {
      calls.push({ url, body: typeof init?.body === 'string' ? JSON.parse(init.body) : null });
      const json = (body: unknown, status = 200) =>
        Promise.resolve(new Response(JSON.stringify(body), { status }));
      if (url === '/auth/api-keys') return json({ keys: [] });
      if (url === '/auth/deposit') return json({ accepted: true });
      if (url.startsWith('/auth/admin')) return json({ makers: 5, takers: 50 });
      return json({ error: 'unexpected' }, 404);
    }),
  );
  return calls;
}

describe('73: Add funds keeps what is entered, and refuses what is not a whole number', () => {
  const fields = () => ({
    usdc: screen.getByLabelText<HTMLInputElement>('USDC to deposit (USDC)'),
    lots: screen.getByLabelText<HTMLInputElement>('XYZ to deposit (lots)'),
    deposit: screen.getByRole<HTMLButtonElement>('button', { name: 'Deposit into live market' }),
  });
  const noteOf = (input: HTMLInputElement) =>
    document.getElementById((input.getAttribute('aria-describedby') ?? '').split(' ')[0] ?? '');
  const modal = () =>
    render(
      <AccountModal
        user={guest}
        authConfig={null}
        xyzQuantum={Q}
        onUserChange={() => undefined}
        onClose={() => undefined}
      />,
    );
  /** The field keeps `text`, says it is not a whole number, and nothing can be sent. */
  const refused = (input: HTMLInputElement, text: string) => {
    const { deposit } = fields();
    expect(input.value).toBe(text);
    expect(input.getAttribute('aria-invalid')).toBe('true');
    expect(noteOf(input)?.textContent).toBe(WHOLE_ONLY_TEXT);
    expect(noteOf(input)?.dataset['tone']).toBe('error');
    expect(deposit.disabled).toBe(true);
    // The steppers never put another number over it.
    const box = input.closest('span');
    for (const b of within(box as HTMLElement).getAllByRole<HTMLButtonElement>('button'))
      expect(b.disabled).toBe(true);
  };

  it('typed key by key: "-5.5e3" USDC and "1.5" lots stay as typed and are refused', async () => {
    const calls = fakeAuth();
    const user = userEvent.setup();
    modal();
    const { usdc, lots, deposit } = fields();
    await user.clear(lots);
    await user.type(lots, '1500');
    await user.clear(usdc);
    await user.type(usdc, '-5.5e3');
    refused(usdc, '-5.5e3');
    await user.clear(usdc);
    await user.type(usdc, '1000');
    await user.clear(lots);
    await user.type(lots, '1.5');
    refused(lots, '1.5');
    // Not 15 lots: the note under it says the problem, not "15 lots = 0.015 XYZ".
    expect(noteOf(lots)?.textContent).not.toMatch(/15 lots/);
    fireEvent.submit(deposit.form as HTMLFormElement);
    expect(calls.filter((c) => c.url === '/auth/deposit')).toEqual([]);
  });

  it('a paste of "1,000.50" stays "1,000.50", never 100050', async () => {
    const calls = fakeAuth();
    const user = userEvent.setup();
    modal();
    const { usdc, lots, deposit } = fields();
    await user.clear(usdc);
    await user.paste('1,000.50');
    refused(usdc, '1,000.50');
    await user.clear(lots);
    await user.paste('-2.500 XYZ');
    refused(lots, '-2.500 XYZ');
    fireEvent.submit(deposit.form as HTMLFormElement);
    expect(calls.filter((c) => c.url === '/auth/deposit')).toEqual([]);
  });

  it('input events with no key (IME, autofill, insertText, drop) are kept as they come', () => {
    fakeAuth();
    modal();
    const { usdc, lots } = fields();
    for (const text of NOT_WHOLE) {
      fireEvent.compositionStart(usdc);
      fireEvent.input(usdc, { target: { value: text }, inputType: 'insertCompositionText' });
      fireEvent.compositionEnd(usdc);
      refused(usdc, text);
      fireEvent.input(lots, { target: { value: text }, inputType: 'insertReplacementText' });
      refused(lots, text);
      fireEvent.change(usdc, { target: { value: '5' } });
      fireEvent.change(lots, { target: { value: '0' } });
    }
  });

  it('whole numbers are sent exactly as typed', async () => {
    const calls = fakeAuth();
    const user = userEvent.setup();
    modal();
    const { usdc, lots, deposit } = fields();
    await user.clear(usdc);
    await user.type(usdc, '1000');
    await user.clear(lots);
    await user.paste('1500');
    expect(usdc.getAttribute('aria-invalid')).toBe('false');
    expect(lots.getAttribute('aria-invalid')).toBe('false');
    expect(noteOf(lots)?.textContent).toBe('1 lot = 0.001 XYZ · 1,500 lots = 1.500 XYZ');
    expect(deposit.disabled).toBe(false);
    await user.click(deposit);
    expect(calls.find((c) => c.url === '/auth/deposit')?.body).toEqual({
      cash: 1_000_000_000,
      base: 1500,
    });
  });

  it('the field has no key filter and no stripping left in its source', () => {
    const src = readFileSync(join(process.cwd(), 'src/ui/AccountModal.tsx'), 'utf8');
    expect(src).not.toMatch(/digitsOnly/);
    expect(src).not.toMatch(/onKeyDown=\{\(e\) => \{\s*\/\/ A typed character/);
    expect(src).not.toMatch(/onPaste/);
    expect(src).not.toMatch(/type="number"/);
  });
});

describe('73: the admin bot counts', () => {
  const admin: AuthUser = { ...guest, kind: 'google', isAdmin: true, role: 'admin' };

  it('a count is a whole number from 1 to the service limit, read as typed', () => {
    expect(MAX_MAKERS).toBe(50);
    expect(MAX_TAKERS).toBe(2000);
    // xynthex-auth clamps to these: a count above is refused here, not clamped there.
    const db = readFileSync(join(process.cwd(), '../crates/xynthex-auth/src/db.rs'), 'utf8');
    expect(db).toContain('let makers = makers.clamp(1, 50);');
    expect(db).toContain('let takers = takers.clamp(1, 2_000);');
    for (const text of ['1.5', '-5.5e3', '1,000', '1e1', '0', '', '51'])
      expect(botCount(text, MAX_MAKERS)).toBeNull();
    expect(botCount('50', MAX_MAKERS)).toBe(50);
    expect(botCount('2000', MAX_TAKERS)).toBe(2000);
    expect(botCount('2001', MAX_TAKERS)).toBeNull();
  });

  it('the fields keep the text, mark it, and Save sends nothing', async () => {
    const calls = fakeAuth();
    const user = userEvent.setup();
    render(
      <AccountModal
        user={admin}
        authConfig={null}
        xyzQuantum={Q}
        onUserChange={() => undefined}
        onClose={() => undefined}
      />,
    );
    await user.click(screen.getByRole('tab', { name: 'Admin Bots' }));
    const makers = screen.getByLabelText<HTMLInputElement>(/Market Makers/);
    const takers = screen.getByLabelText<HTMLInputElement>(/Takers/);
    expect(makers.type).toBe('text');
    expect(takers.type).toBe('text');
    for (const [text, how] of [
      ['1.5', 'type'],
      ['-5.5e3', 'type'],
      ['1,000', 'paste'],
      ['60', 'type'],
    ] as const) {
      await user.clear(makers);
      if (how === 'type') await user.type(makers, text);
      else await user.paste(text);
      expect(makers.value).toBe(text);
      expect(makers.getAttribute('aria-invalid')).toBe('true');
      await user.click(screen.getByRole('button', { name: 'Save for next run' }));
      expect(screen.getByRole('alert').textContent).toContain(BOT_COUNT_TEXT);
    }
    expect(calls.filter((c) => c.url.startsWith('/auth/admin') && c.body !== null)).toEqual([]);
    await user.clear(makers);
    await user.type(makers, '7');
    expect(makers.getAttribute('aria-invalid')).toBe('false');
    expect(takers.getAttribute('aria-invalid')).toBe('false');
  });
});

// The order fields: a perpetual of tick 0.5 and lot 0.01 (one contract of 1 XYZ).
const perp = {
  id: 42,
  symbol: 'XYZ-PERP',
  kind: 'Perpetual',
  underlying: 'XYZ',
  quote: 'USDC',
  tick: publishedFromWire('0.5'),
  lot: publishedFromWire('0.01'),
  contractSize: publishedFromWire('1'),
  minQty: 1n,
  maxQty: 1_000_000n,
  expiry: 0n,
  strike: publishedFromWire('0'),
  putCall: 'None',
  status: 'Active',
} as unknown as Instrument;
const perpMarket = {
  instrument: (id: number) => (id === 42 ? perp : undefined),
  subscribe: () => () => undefined,
  version: () => 0,
  connectionState: () => 'open',
  trades: () => [],
  mark: () => publishedFromWire('1000'),
  indexValue: () => null,
} as unknown as MarketStore;

const welcome = {
  type: 'welcome',
  protocol: 1,
  feed: 1,
  heartbeatMs: 1000,
  account: 7,
  runId: 'r',
  cashDecimals: 6,
  xyzQuantum: '0.001',
};
function session(): { orders: OrdersClient; s: FakeSocket } {
  const net = new FakeNet();
  const orders = new OrdersClient({
    url: 'u',
    token: 't',
    socket: net.factory,
    timers: new FakeTimers(),
  });
  orders.start();
  const s = net.last();
  s.open();
  s.emit(welcome);
  act(() => {
    orders.openSession('off');
    s.emit({
      type: 'sessionInfo',
      session: 3,
      account: 7,
      cod: 'off',
      cashDecimals: 6,
      xyzQuantum: '0.001',
    });
  });
  return { orders, s };
}

/** A price as the order fields read it, or null when refused. */
const ticks = (text: string) => {
  try {
    return parsePrice(text, perp.tick);
  } catch (e) {
    if (e instanceof UnitsError) return null;
    throw e;
  }
};
const lots = (text: string) => {
  try {
    return parseQuantity(text, perp.lot);
  } catch (e) {
    if (e instanceof UnitsError) return null;
    throw e;
  }
};

describe('73: the order fields read a number one defined way, or refuse it', () => {
  it('thousands separators only as the app writes them; a sign, an exponent or a comma decimal is refused', () => {
    // As the app writes a number: exact.
    expect(plainDecimal('1,000.50')).toBe('1000.50');
    expect(ticks('1,000.50')).toBe(2001n);
    expect(lots('1.5')).toBe(150n);
    expect(lots('1,000')).toBe(100_000n);
    // Anything else is no number: never a guess.
    for (const text of [
      '-5.5e3',
      '5.5e3',
      '1e5',
      '1.000,50',
      '1,5',
      '1,0000',
      '10,00',
      '1 000',
      '--5',
      '5-',
    ])
      expect(plainDecimal(text)).toBeNull();
    expect(ticks('-5.5e3')).toBeNull();
    expect(ticks('-500')).toBeNull();
    expect(lots('1,5')).toBeNull();
  });

  it('the ticket: price and quantity keep the text; refused or exact', async () => {
    const { orders } = session();
    const user = userEvent.setup();
    render(<TicketPanel orders={orders} instrument={perp} />);
    const price = screen.getByLabelText<HTMLInputElement>('price');
    const qty = screen.getByLabelText<HTMLInputElement>('quantity');
    await user.clear(price);
    await user.type(price, '-5.5e3');
    expect(price.value).toBe('-5.5e3');
    expect(price.getAttribute('aria-invalid')).toBe('true');
    await user.clear(price);
    await user.paste('1,000.50');
    expect(price.value).toBe('1,000.50');
    expect(price.getAttribute('aria-invalid')).toBe('false');
    await user.clear(qty);
    await user.type(qty, '1.5');
    expect(qty.value).toBe('1.5');
    expect(qty.getAttribute('aria-invalid')).toBe('false');
    // The ticket sends 1.5, not 15: its submit names the quantity it sends.
    const submit = screen
      .getAllByRole<HTMLButtonElement>('button')
      .find((b) => b.type === 'submit' && /^Buy\b/.test(b.textContent));
    expect(submit?.textContent).toMatch(/^Buy 1\.50\b/);
    await user.clear(qty);
    await user.paste('1.000,50');
    expect(qty.value).toBe('1.000,50');
    expect(qty.getAttribute('aria-invalid')).toBe('true');
    fireEvent.input(qty, { target: { value: '-5.5e3' }, inputType: 'insertReplacementText' });
    expect(qty.value).toBe('-5.5e3');
    expect(qty.getAttribute('aria-invalid')).toBe('true');
    expect(ticketProblems(perp, 'limit', '1,000.50', '1.5')).toEqual({ price: null, qty: null });
    expect(ticketProblems(perp, 'limit', '-5.5e3', '1,5')).toEqual({
      price: 'Price is not a number',
      qty: 'Quantity is not a number',
    });
  });

  it('inline Modify: the text stays; a bad one is refused, a good one sent exactly', async () => {
    const { orders, s } = session();
    act(() => {
      s.emit({
        type: 'openOrder',
        seq: '10',
        t: '1806048000000000000',
        orderId: '5001',
        clOrdId: '1',
        session: 3,
        instrument: 42,
        side: 'buy',
        price: '3001',
        leaves: '200',
        cumQty: '0',
        status: 'new',
      });
    });
    const user = userEvent.setup();
    render(<OpenOrders orders={orders} market={perpMarket} />);
    fireEvent.click(screen.getByLabelText('modify 5001'));
    const price = screen.getByLabelText<HTMLInputElement>('new price 5001');
    const qty = screen.getByLabelText<HTMLInputElement>('new quantity 5001');
    const before = s.sent.length;
    await user.clear(price);
    await user.type(price, '-5.5e3');
    expect(price.value).toBe('-5.5e3');
    fireEvent.keyDown(price, { key: 'Enter' });
    expect(price.getAttribute('aria-invalid')).toBe('true');
    expect(s.sent.length).toBe(before);
    await user.clear(price);
    await user.paste('1,000.50');
    await user.clear(qty);
    await user.type(qty, '1.5');
    expect([price.value, qty.value]).toEqual(['1,000.50', '1.5']);
    fireEvent.keyDown(price, { key: 'Enter' });
    expect(s.sent.length).toBe(before + 1);
    expect(s.sent.at(-1)).toMatchObject({ price: '2001', qty: '150' });
  });

  it('the stop form: the fields keep the text; the ticket is refused or exact', async () => {
    const { orders } = session();
    const user = userEvent.setup();
    render(<StopTab orders={orders} instrument={perp} market={perpMarket} />);
    await user.click(screen.getByRole('button', { name: 'Stop' }));
    const level = screen.getByLabelText<HTMLInputElement>('trigger price');
    const qty = screen.getByLabelText<HTMLInputElement>('trigger quantity');
    await user.type(level, '-5.5e3');
    await user.clear(qty);
    await user.paste('1,000.50');
    expect([level.value, qty.value]).toEqual(['-5.5e3', '1,000.50']);
    const form = {
      kind: 'stopMarket',
      side: 'sell',
      source: 'mark',
      price: '',
      tif: 'gtc',
      reduceOnly: false,
    } as const;
    expect(stopTicket(perp, { ...form, level: '-5.5e3', qty: '1' })).toBe(
      'Trigger price must be a positive multiple of the tick',
    );
    expect(stopTicket(perp, { ...form, level: '900', qty: '1,5' })).toBe(
      'Quantity is not a number',
    );
    expect(stopTicket(perp, { ...form, level: '1,000.50', qty: '1.5' })).toMatchObject({
      level: 2001n,
      qty: 150n,
    });
  });

  it('TP/SL: a price that is not one is marked as it is typed, the text kept', async () => {
    const { orders } = session();
    const user = userEvent.setup();
    render(<TpSl orders={orders} market={perpMarket} instrument={perp} lots={1000n} />);
    await user.click(screen.getByRole('button', { name: 'TP/SL XYZ-PERP position' }));
    const tp = screen.getByLabelText<HTMLInputElement>('take profit price');
    const sl = screen.getByLabelText<HTMLInputElement>('stop loss price');
    expect(tp.getAttribute('aria-invalid')).toBe('false');
    await user.type(tp, '-5.5e3');
    expect(tp.value).toBe('-5.5e3');
    expect(tp.getAttribute('aria-invalid')).toBe('true');
    await user.click(sl);
    await user.paste('1,000.50');
    expect(sl.value).toBe('1,000.50');
    expect(sl.getAttribute('aria-invalid')).toBe('false');
    expect(tpSlPriceOk(perp, '1.000,50')).toBe(false);
    expect(tpSlTickets(perp, 1000n, '', '1,000.50', 'mark', '1.5')).toMatchObject([
      { level: 2001n, qty: 150n },
    ]);
  });
});

describe('74: the forward label beside the ATM pill', () => {
  const JAN05 = '1799107200000000000';
  const STRIKES = Array.from({ length: 13 }, (_, n) => 920 + 10 * n);

  /** The QA's chain: strikes 920 to 1,040, the forward given (ATM 980), index 977.08. */
  function setup(forward: string) {
    let feed = 1;
    const rel = () => released((feed += 1));
    const net = new FakeNet();
    const options = { url: 'u', token: 't', socket: net.factory, timers: new FakeTimers() };
    const market = new MarketClient(options);
    const orders = new OrdersClient(options);
    market.start();
    const ms = net.last();
    ms.open();
    ms.emit({ ...welcome, heartbeatMs: 0 });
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
          definition(id, `XYZ-20270105-${String(k)}-${pc[0]}`, 'Option', id, {
            expiry: JAN05,
            strike: String(k),
            putCall: pc,
          }),
        );
    });
    ms.emit({
      type: 'refSnapshot',
      ...rel(),
      refSeq: '1',
      index: { eventT: '1', value: '977.08', stale: false },
      forwards: [{ expiry: JAN05, eventT: '1', value: forward }],
      fixings: [],
    });
    return { market, orders };
  }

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
      'the chain strip on Trade',
      (c: ReturnType<typeof setup>) => (
        <CompactChain
          market={c.market}
          orders={c.orders}
          expiry={BigInt(JAN05)}
          selected={null}
          onSelect={() => {}}
          onTrade={() => {}}
        />
      ),
    ],
  ] as const) {
    for (const [forward, edge, title] of [
      ['976.64', 'top', 'Forward 976.64 · index 977.08: the line between strikes 970 and 980'],
      ['982.40', 'bottom', 'Forward 982.40 · index 977.08: the line between strikes 980 and 990'],
    ] as const) {
      it(`${name}, F ${forward}: the label has the detail as its title, the ATM cell is described by it`, () => {
        render(view(setup(forward)));
        const note = screen.getByRole('note', { name: /^forward / });
        // Hover: the label itself takes the pointer and has the whole text.
        expect(note.getAttribute('title')).toBe(title);
        // Without a pointer: the ATM strike cell is described by the detail.
        const atm = document.querySelector<HTMLElement>(
          'tr[data-atm="true"] > td[data-sticky="both"]',
        );
        expect(atm?.querySelector('[class*="atmPill"]')?.textContent).toBe('980ATM');
        const ids = (atm?.getAttribute('aria-describedby') ?? '').split(' ');
        expect(ids).toHaveLength(1);
        // A node in the label (QA 75: its text is the whole detail, index
        // included); the label's name is the same detail.
        const described = document.getElementById(ids[0] ?? '');
        expect(described?.parentElement).toBe(note);
        expect(described?.textContent).toBe(note.getAttribute('aria-label'));
        expect(note.getAttribute('aria-label')).toMatch(
          /^forward [\d.]+, index 977\.08, between strikes/,
        );
        expect(note.querySelector('[class*="forwardText"]')?.textContent).toBe(`F ${forward}`);
        // Its pill stands off the line on the side away from it.
        expect(atm?.dataset['forwardEdge']).toBe(edge);
        // No other strike cell is described or shifted.
        expect(document.querySelectorAll('td[aria-describedby]')).toHaveLength(1);
        expect(document.querySelectorAll('td[data-forward-edge]')).toHaveLength(1);
      });
    }
  }

  it('the described cell names an element that is there', () => {
    const c = setup('976.64');
    render(
      <CompactChain
        market={c.market}
        orders={c.orders}
        expiry={BigInt(JAN05)}
        selected={null}
        onSelect={() => {}}
        onTrade={() => {}}
      />,
    );
    // Every described cell names an element that is there.
    for (const td of document.querySelectorAll('td[aria-describedby]'))
      expect(document.getElementById(td.getAttribute('aria-describedby') ?? '')).not.toBeNull();
  });

  it('2.5 px between the label and the pill at the measured positions; rows never move', () => {
    const s = css('OptionsChain.module.css');
    // The pill: 12 px of line and its 1 px border, 14 px in the 16 px of the
    // strikes' text; 1 px off the line by a transform (no row moves, 68).
    const pill = rule(s, '.atmPill');
    expect(pill).toMatch(/line-height: 12px;/);
    expect(pill).toMatch(/border: 1px solid var\(--option-atm\);/);
    expect(pill).toMatch(/padding: 0 8px;/);
    expect(rule(s, ".table td[data-forward-edge='top'] .atmPill")).toMatch(
      /transform: translateY\(1px\);/,
    );
    expect(rule(s, ".table td[data-forward-edge='bottom'] .atmPill")).toMatch(
      /transform: translateY\(-1px\);/,
    );
    // The label: 8 px, centred on the line, taking the pointer for its title.
    const tag = rule(s, '.forwardTag');
    expect(tag).toMatch(/height: 8px;/);
    expect(tag).toMatch(/transform: translate\(-50%, calc\(50% \+ 0\.5px\)\);/);
    expect(tag).not.toMatch(/pointer-events: none;/);
    // Measured in Chromium (Playwright) at 1440 x 757 and 768 x 757, on the
    // Chain view and the Trade strip, F 976.64 and F 982.40: 2.5 px between
    // the label and the pill (it was 0.5 px, the pill's border met the
    // label), the label still 0.5 px clear of the strikes' text, and every
    // row at the same top before and after the forward crossed 980.
  });
});
