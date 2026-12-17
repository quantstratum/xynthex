// @vitest-environment jsdom
// XM8-18: the size limits as the venue checks them (CORE 8.3.5), in the
// ticket, the Stop form and TP/SL; the dust close below the minimum; TP/SL
// on a position above the maximum; Close all's reason.
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { SettledNotice } from '../src/ui/App';
import { afterEach, describe, expect, it } from 'vitest';
import { AccountStore, SETTLED_KEPT } from '../src/store/account';
import type { Instrument } from '../src/store/market';
import { publishedFromWire } from '../src/units';
import { sizeProblem } from '../src/ui/sizeLimits';
import { stopTicket } from '../src/ui/StopTab';
import { nothingToClose, ticketProblem } from '../src/ui/Trading';
import { byExpiry, settledText, settledTotal } from '../src/ui/settledText';
import { rejectText } from '../src/ui/triggerText';
import { decodeOrder } from '../src/wire/orders';
import { tpSlDefaultQty, tpSlPartsNote, tpSlTickets } from '../src/ui/TpSl';

afterEach(cleanup);

/** XYZ-PERP: lot 0.01, min 0.05 (5 lots), max 10.00 (1000 lots). */
const perp = {
  id: 42,
  symbol: 'XYZ-PERP',
  kind: 'Perpetual',
  tick: publishedFromWire('0.5'),
  lot: publishedFromWire('0.01'),
  contractSize: publishedFromWire('1'),
  minQty: 5n,
  maxQty: 1000n,
  expiry: 0n,
  strike: publishedFromWire('0'),
  putCall: 'None',
  status: 'Active',
} as unknown as Instrument;

const between = 'Quantity must be between 0.05 and 10.00';

describe('the size limits', () => {
  it('below the minimum, only a market order reducing the position, at most its size, passes', () => {
    const long3 = { position: 3n, side: 'sell' as const, atMarket: true };
    expect(sizeProblem(perp, 3n, long3)).toBeNull();
    expect(sizeProblem(perp, 2n, long3)).toBeNull();
    expect(sizeProblem(perp, 4n, long3)).toBe(between);
    expect(sizeProblem(perp, 3n, { ...long3, atMarket: false })).toBe(
      'Below the min order size of 0.05, the position closes at market only: use Close',
    );
    expect(sizeProblem(perp, 3n, { ...long3, side: 'buy' })).toBe(between);
    expect(sizeProblem(perp, 3n, null)).toBe(between);
    expect(sizeProblem(perp, 1001n, long3)).toBe(between);
    expect(sizeProblem(perp, 5n, null)).toBeNull();
  });

  it('the ticket admits the dust close at market only, never past the position', () => {
    const long3 = { position: 3n, side: 'sell' as const, atMarket: true };
    expect(ticketProblem(perp, 'market', '', '0.03', null, long3)).toBeNull();
    expect(ticketProblem(perp, 'market', '', '0.04', null, long3)).toBe(between);
    const limit = { ...long3, atMarket: false };
    expect(ticketProblem(perp, 'limit', '1500', '0.03', null, limit)).toMatch(/at market only/);
    expect(ticketProblem(perp, 'market', '', '0.03', null, null)).toBe(between);
  });

  it('the Stop form checks the size at placement, with the ticket sentences', () => {
    const form = (qty: string, reduceOnly: boolean) => ({
      kind: 'stopMarket' as const,
      side: 'sell' as const,
      source: 'mark' as const,
      level: '1400',
      price: '',
      tif: 'gtc' as const,
      qty,
      reduceOnly,
    });
    expect(stopTicket(perp, form('11', false), 0n)).toBe(between);
    expect(stopTicket(perp, form('0.03', false), 3n)).toBe(between);
    // A trigger rests: no dust close, the venue would refuse it.
    expect(stopTicket(perp, form('0.03', true), 3n)).toMatch(/at market only/);
    expect(typeof stopTicket(perp, form('0.05', true), 10n)).toBe('object');
    expect(stopTicket(perp, form('0.015', false), 0n)).toBe(
      'Quantity must be a multiple of the lot 0.01',
    );
    expect(rejectText('quantityOutOfRange')).toBe(
      "the quantity is outside the instrument's min and max order size",
    );
  });
});

describe('TP/SL and the size limits', () => {
  it('a position above the maximum is protected in parts: prefilled at the maximum, never split', () => {
    expect(tpSlDefaultQty(perp, 1500n)).toBe(1000n);
    expect(tpSlPartsNote(perp, 1500n)).toBe(
      'The position (15.00) is larger than the max order size (10.00): protect it in parts, up to 10.00 per pair.',
    );
    // The whole 15.00 is refused before it is sent.
    expect(tpSlTickets(perp, 1500n, '1600', '1400', 'mark')).toBe(between);
    const legs = tpSlTickets(perp, 1500n, '1600', '1400', 'mark', '10.00');
    expect(Array.isArray(legs) && legs.map((l) => [l.qty, l.side, l.reduceOnly])).toEqual([
      [1000n, 'sell', true],
      [1000n, 'sell', true],
    ]);
    // Then the rest, in a second pair.
    const rest = tpSlTickets(perp, 500n, '', '1400', 'mark', '5.00');
    expect(Array.isArray(rest) && rest.map((l) => l.qty)).toEqual([500n]);
    expect(tpSlPartsNote(perp, 1000n)).toBeNull();
  });

  it('a dust position has no TP/SL: it closes at market only', () => {
    expect(tpSlTickets(perp, -3n, '', '1600', 'mark', '0.03')).toMatch(/at market only/);
    expect(tpSlTickets(perp, -3n, '', '1600', 'mark', '0.02')).toMatch(/at market only/);
  });
});

describe('Close all', () => {
  it('a disabled Close all says why: the plan reason, else no position', () => {
    expect(nothingToClose({ skipped: [] })).toBe('No position to close');
    expect(
      nothingToClose({
        skipped: ['XYZ-PERP: larger than the max order size, close it from the ticket'],
      }),
    ).toBe('XYZ-PERP: larger than the max order size, close it from the ticket');
  });
});

describe('settlements at expiry', () => {
  const call = {
    ...perp,
    id: 7,
    symbol: 'XYZ-20270326-1000-C',
    kind: 'Option',
    tick: publishedFromWire('0.01'),
    lot: publishedFromWire('0.01'),
  } as unknown as Instrument;
  const market = { instrument: (id: number) => (id === 7 ? call : undefined) } as never;

  it('the frame and the snapshot decode, the store keeps each once, and the text says it', () => {
    const frame = {
      type: 'settled',
      seq: '90',
      t: '1806048000000000000',
      instrument: 7,
      lots: '1000',
      price: '1010.00',
      cash: '100000000',
    };
    const m = decodeOrder(frame);
    expect(m?.type).toBe('settled');
    const store = new AccountStore();
    if (m !== null) store.apply(m);
    const snap = decodeOrder({
      type: 'accountSnapshot',
      id: 1,
      seq: '91',
      t: '1806048000000000001',
      orders: [],
      positions: [],
      collateral: null,
      liquidation: null,
      settled: [frame, { ...frame, seq: '80', instrument: 8, lots: '-200', cash: '-5000000' }],
    });
    if (snap !== null) store.apply(snap);
    expect(store.settlements().map((s) => [s.seq, s.instrument])).toEqual([
      [90n, 7],
      [80n, 8],
    ]);
    const first = store.settlements()[0];
    expect(first && settledText(market, first, 6)).toBe(
      'XYZ-20270326-1000-C expired: settled long 10.00 at 1,010.00, +100.00 USDC',
    );
    const second = store.settlements()[1];
    expect(second && settledText(market, second, 6)).toBe(
      'instrument 8 expired: settled short 200 lots at 1010.00, -5.00 USDC',
    );
  });

  const row = (seq: number, instrument: number, cash: string) =>
    decodeOrder({
      type: 'settled',
      seq: String(seq),
      t: '1',
      instrument,
      lots: '100',
      price: '1010.00',
      cash,
    });

  it('one expiry that settles several positions is one notice: each row, the count and the total', () => {
    const store = new AccountStore();
    for (const m of [row(80, 9, '1000000'), row(90, 7, '100000000'), row(90, 8, '-5000000')]) {
      if (m !== null) store.apply(m);
    }
    const rows = byExpiry(store.settlements())[0] ?? [];
    expect(rows.map((s) => s.instrument).sort()).toEqual([7, 8]);
    expect(settledTotal(rows, 6)).toBe('2 positions expired and settled: +95.00 USDC in all');
  });

  it('positions settled at the run change are kept apart by symbol and say so (ADR 0026)', () => {
    const store = new AccountStore();
    const atStart = (symbol: string, lots: string, cash: string) => ({
      type: 'settled',
      seq: '1',
      t: '1',
      instrument: 0,
      lots,
      price: '1010.3',
      cash,
      atRunStart: symbol,
    });
    const call = atStart('XYZ-20270107-1000-C', '3', '1030000');
    // The call twice: a reload's snapshot repeats a live row.
    for (const f of [call, atStart('XYZ-20270107-1100-P', '-2', '0'), call]) {
      const m = decodeOrder(f);
      if (m !== null) store.apply(m);
    }
    const rows = store.settlements();
    expect(rows.map((s) => s.atRunStart).sort()).toEqual([
      'XYZ-20270107-1000-C',
      'XYZ-20270107-1100-P',
    ]);
    const kept = rows.find((s) => s.atRunStart === 'XYZ-20270107-1000-C');
    expect(kept && settledText(market, kept, 6)).toBe(
      'XYZ-20270107-1000-C expired between runs: settled long 3 lots at 1010.3 at the run change, +1.03 USDC',
    );
    expect(settledTotal(byExpiry(rows)[0] ?? [], 6)).toBe(
      '2 positions settled at the run change: +1.03 USDC in all',
    );
    // An expiry's row has no `atRunStart`.
    const plain = row(90, 7, '1');
    expect(plain?.type === 'settled' && plain.atRunStart).toBeUndefined();
  });

  it('the notice lists the expiry, and a dismissal holds across a reload of the same run', () => {
    window.localStorage.clear();
    const store = new AccountStore();
    for (const m of [row(90, 7, '100000000'), row(90, 8, '-5000000')]) {
      if (m !== null) store.apply(m);
    }
    const orders = { account: store, runId: () => 'r1' } as never;
    const client = { store: market, welcomeMessage: () => ({ runId: 'r1' }) } as never;
    const first = render(<SettledNotice orders={orders} market={client} />);
    expect(screen.getByRole('status').textContent).toMatch(/^2 positions expired and settled/);
    expect(screen.getAllByRole('listitem')).toHaveLength(2);
    fireEvent.click(screen.getByRole('button', { name: 'Dismiss' }));
    expect(screen.queryByRole('status')).toBeNull();
    first.unmount();
    render(<SettledNotice orders={orders} market={client} />);
    expect(screen.queryByRole('status')).toBeNull();
    cleanup();
    const other = { account: store, runId: () => 'r2' } as never;
    render(<SettledNotice orders={other} market={client} />);
    expect(screen.getByRole('status')).toBeTruthy();
  });

  it('every expiry not yet dismissed is in the one notice, newest first (XM8-23)', () => {
    window.localStorage.clear();
    const store = new AccountStore();
    for (const m of [row(80, 7, '100000000'), row(90, 8, '0'), row(90, 9, '-5000000')]) {
      if (m !== null) store.apply(m);
    }
    const orders = { account: store, runId: () => 'r1' } as never;
    const client = { store: market, welcomeMessage: () => ({ runId: 'r1' }) } as never;
    const view = render(<SettledNotice orders={orders} market={client} />);
    const notice = screen.getByRole('status');
    // Both expiries: the newer one's two rows under its total, then the older one.
    // (No session: the amounts are in raw quanta.)
    expect(notice.textContent).toMatch(/^2 positions expired and settled: -5000000 USDC in all/);
    expect(notice.textContent).toContain('100000000 USDC');
    const expiries = notice.querySelectorAll(':scope > ul > li');
    expect(expiries).toHaveLength(2);
    expect(expiries[1]?.textContent).toMatch(/expired: settled long .* 100000000 USDC$/);
    // One Dismiss covers both: the run's mark is the newest seq shown.
    fireEvent.click(screen.getByRole('button', { name: 'Dismiss' }));
    expect(screen.queryByRole('status')).toBeNull();
    view.unmount();
    // A later expiry shows alone; the dismissed ones stay dismissed.
    const later = row(95, 7, '2000000');
    if (later !== null) store.apply(later);
    render(<SettledNotice orders={orders} market={client} />);
    expect(screen.getByRole('status').querySelectorAll('li')).toHaveLength(0);
    expect(screen.getByRole('status').textContent).toMatch(/ 2000000 USDC/);
  });

  it('groups by seq even when the rows of one expiry are not adjacent', () => {
    const r = (seq: number, instrument: number) =>
      ({ seq: BigInt(seq), instrument }) as unknown as Parameters<typeof byExpiry>[0][number];
    expect(byExpiry([r(90, 1), r(80, 2), r(90, 3)]).map((g) => g.map((x) => x.instrument))).toEqual(
      [[1, 3], [2]],
    );
  });

  it('nothing shows before the order session names its run; then it does (XM8-23)', () => {
    window.localStorage.clear();
    const store = new AccountStore();
    const m = row(90, 7, '100000000');
    if (m !== null) store.apply(m);
    let run: string | null = null;
    const orders = { account: store, runId: () => run } as never;
    const client = { store: market } as never;
    const view = render(<SettledNotice orders={orders} market={client} />);
    expect(screen.queryByRole('status')).toBeNull();
    run = 'r1';
    view.rerender(<SettledNotice orders={orders} market={client} />);
    expect(screen.getByRole('status')).toBeTruthy();
  });

  it("XM8-18's per expiry keys: the newest one becomes the run's mark; older expiries stay away (XM8-23)", () => {
    window.localStorage.clear();
    window.localStorage.setItem('xynthex.settledDismissed.r1.90', '1');
    window.localStorage.setItem('xynthex.settledDismissed.r0.12', '1');
    const store = new AccountStore();
    for (const m of [row(70, 7, '1'), row(80, 8, '1'), row(90, 9, '1')]) {
      if (m !== null) store.apply(m);
    }
    const orders = { account: store, runId: () => 'r1' } as never;
    render(<SettledNotice orders={orders} market={{ store: market } as never} />);
    expect(screen.queryByRole('status')).toBeNull();
    expect(window.localStorage.getItem('xynthex.settledSeen.r1')).toBe('90');
    expect(window.localStorage.getItem('xynthex.settledDismissed.r1.90')).toBeNull();
    expect(window.localStorage.getItem('xynthex.settledDismissed.r0.12')).toBeNull();
  });

  it('a long run of expiries: the newest five listed, the rest counted; one Dismiss, one key (XM8-23)', () => {
    window.localStorage.clear();
    window.localStorage.setItem('xynthex.settledSeen.r0', '5');
    const store = new AccountStore();
    for (let n = 1; n <= 8; n++) {
      const m = row(n * 10, n, '1');
      if (m !== null) store.apply(m);
    }
    const orders = { account: store, runId: () => 'r1' } as never;
    render(<SettledNotice orders={orders} market={{ store: market } as never} />);
    const items = screen.getByRole('status').querySelectorAll(':scope > ul > li');
    expect(items).toHaveLength(6);
    expect(items[5]?.textContent).toBe('And 3 earlier expiries, in Account events.');
    fireEvent.click(screen.getByRole('button', { name: 'Dismiss' }));
    expect(screen.queryByRole('status')).toBeNull();
    expect(window.localStorage.getItem('xynthex.settledSeen.r1')).toBe('80');
    // The other run's mark is dropped: one key at most.
    expect(window.localStorage.getItem('xynthex.settledSeen.r0')).toBeNull();
  });

  it('keeps as many settlements as the server, 64', () => {
    const store = new AccountStore();
    for (let n = 1; n <= 70; n++) {
      const m = row(n, 7, '1');
      if (m !== null) store.apply(m);
    }
    expect(SETTLED_KEPT).toBe(64);
    expect(store.settlements()).toHaveLength(64);
    expect(store.settlements().at(-1)?.seq).toBe(7n);
  });
});
