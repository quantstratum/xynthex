// @vitest-environment jsdom
// QA N158: a settled expiry has no forward. Chain says the price it settled
// at, with no basis, also on a page opened after the expiry.
import { act, cleanup, render, screen, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { type CandleGet, MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import { forwardLabel, OptionsChain } from '../src/ui/OptionsChain';
import { publishedFromWire } from '../src/units';
import { decodeSettlements } from '../src/wire/settlements';
import { definition, FakeNet, FakeTimers } from './fake';

afterEach(cleanup);
beforeEach(() => {
  localStorage.clear();
});

const EXPIRY = '1799107200000000000';
const LATER = '1799193600000000000';
const STRIKES = Array.from({ length: 13 }, (_, n) => 920 + 10 * n);

function setup(
  forwards: readonly { expiry: string; value: string }[],
  get: CandleGet,
  status = 'Active',
) {
  let feed = 1;
  // Every release is at the expiry or after it.
  const rel = () => {
    feed += 1;
    return { feedSeq: String(feed), releaseT: String(BigInt(EXPIRY) + BigInt(feed)) };
  };
  const net = new FakeNet();
  const options = { url: 'u', token: 't', socket: net.factory, timers: new FakeTimers() };
  const market = new MarketClient(options, get);
  const orders = new OrdersClient(options);
  market.start();
  const ms = net.last();
  ms.open();
  ms.emit({
    type: 'welcome',
    protocol: 1,
    feed: 1,
    heartbeatMs: 0,
    account: 7,
    runId: 'r',
    cashDecimals: 6,
    xyzQuantum: '0.001',
  });
  market.watch('all');
  const sub = (ms.sent as { type: string; id: number }[]).find((m) => m.type === 'subscribe');
  ms.emit({ type: 'definitionsEnd', id: sub?.id ?? 0, defSeq: '0' });
  market.watch('reference');
  let id = 100;
  for (const expiry of [EXPIRY, LATER])
    for (const k of STRIKES)
      for (const putCall of ['Call', 'Put'] as const) {
        ms.emit(
          definition(id, `XYZ-${expiry}-${String(k)}-${putCall}`, 'Option', id - 99, {
            expiry,
            strike: String(k),
            putCall,
            tick: '0.01',
            status: expiry === EXPIRY ? status : 'Active',
          }),
        );
        id += 1;
      }
  ms.emit({
    type: 'refSnapshot',
    ...rel(),
    refSeq: '1',
    index: { eventT: '1', value: '980.00', stale: false },
    forwards: forwards.map((f) => ({ ...f, eventT: '1' })),
    fixings: [],
  });
  ms.emit({ type: 'releaseEnd', ...rel() });
  render(
    <OptionsChain
      market={market}
      orders={orders}
      selected={null}
      onSelect={() => {}}
      onTrade={() => {}}
      ticket={null}
      picked={null}
      onPick={() => {}}
    />,
  );
  return { market, ms, rel };
}

const none: CandleGet = () =>
  Promise.resolve({ ok: false, status: 503, json: () => Promise.resolve({}) });

/** The figures of the first two rows of the term structure. */
const terms = () =>
  within(screen.getByRole('group', { name: 'term structure rows' }))
    .getAllByRole('row')
    .slice(1, 3)
    .map((r) => [...r.querySelectorAll('td')].slice(1, 3).map((c) => c.textContent));

describe('QA N158: a settled expiry in Chain', () => {
  it('the settlement takes the place of the forward, with no basis', () => {
    const c = setup(
      [
        { expiry: EXPIRY, value: '977.16' },
        { expiry: LATER, value: '981.00' },
      ],
      none,
    );
    expect(terms()).toEqual([
      ['977.16', '-2.84'],
      ['981.00', '+1.00'],
    ]);
    act(() => {
      c.ms.emit({
        type: 'settlement',
        ...c.rel(),
        refSeq: '2',
        eventT: EXPIRY,
        expiry: EXPIRY,
        price: '977.20',
      });
      c.ms.emit({ type: 'releaseEnd', ...c.rel() });
    });
    expect(c.market.store.forward(BigInt(EXPIRY))).toBeNull();
    expect(screen.getByRole('cell', { name: 'Not applicable after settlement' })).toBeTruthy();
    expect(terms()).toEqual([
      ['Settle 977.20', '—'],
      ['981.00', '+1.00'],
    ]);
    expect(
      screen.getByRole('note', { name: 'settlement price 977.20, between strikes 970 and 980' }),
    ).toBeTruthy();
    expect(screen.queryByRole('note', { name: /^forward / })).toBeNull();
    expect(screen.getByText('In the money (vs settlement)')).toBeTruthy();
  });

  it('a page opened after the expiry reads the price and places the strikes', async () => {
    const get = vi.fn<CandleGet>(() =>
      Promise.resolve({
        ok: true,
        status: 200,
        json: () => Promise.resolve({ settlements: [{ expiry: EXPIRY, price: '977.20' }] }),
      }),
    );
    setup([{ expiry: LATER, value: '981.00' }], get);
    expect(
      await screen.findByRole('note', {
        name: 'settlement price 977.20, between strikes 970 and 980',
      }),
    ).toBeTruthy();
    const reads = get.mock.calls.filter(([url]) => url === '/api/v1/reference');
    expect(reads).toEqual([['/api/v1/reference', { headers: { Authorization: 'Bearer t' } }]]);
  });

  it('says what it waits for while the price is not known', () => {
    setup([{ expiry: LATER, value: '981.00' }], none);
    expect(screen.getByText('Waiting for the settlement price to place the strikes.')).toBeTruthy();
  });

  for (const [status, name, shown] of [
    ['Expired', 'mark 57.20 Expired, in the money;', '57.20 Expired'],
    ['Active', 'mark 57.20, in the money;', '57.20'],
  ] as const)
    it(`the name of a mark says what shows: ${status} (QA N159)`, () => {
      const c = setup([{ expiry: EXPIRY, value: '977.16' }], none, status);
      act(() => {
        c.ms.emit({
          type: 'bookSnapshot',
          ...c.rel(),
          instrument: 100,
          instSeq: '1',
          part: 0,
          lastPart: true,
          levels: [],
        });
        c.ms.emit({
          type: 'mark',
          ...c.rel(),
          instrument: 100,
          instSeq: '2',
          eventT: '2',
          value: '57.20',
          status: 'Fair',
        });
        c.ms.emit({ type: 'releaseEnd', ...c.rel() });
      });
      const mark = document.querySelector('[data-mark-of="100"]');
      expect(mark?.getAttribute('aria-label')).toContain(name);
      expect(mark?.textContent).toContain(shown);
    });

  it('the label and the decoder', () => {
    const p = publishedFromWire;
    expect(forwardLabel(p('977.2'), p('970'), { index: p('980'), next: p('980') }, true)).toEqual({
      text: 'Settle 977.20',
      aria: 'settlement price 977.20, between strikes 970 and 980',
      title: 'Settlement price 977.20: the line between strikes 970 and 980',
    });
    expect(decodeSettlements({ settlements: [] })).toEqual([]);
    expect(decodeSettlements({})).toBeNull();
    expect(decodeSettlements({ settlements: [{ expiry: 1, price: '2' }] })).toBeNull();
    expect(decodeSettlements(null)).toBeNull();
  });
});
