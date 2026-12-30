// @vitest-environment jsdom
// QA round 25. Item 86: a market option ticket the book could not fill
// whole showed the premium, fee, margin and collateral after for the part
// it fills but "—" for Max loss and Break-even at expiry; they are now for
// that part too, with the same "for the n of m the book fills" title.
// Item 87: a market order's Max size showed the book's depth alone (it
// moved with every tick) whatever the margin allowed; it now shows the
// smaller of the book's depth and the account's limit, and which binds:
// "100 · book depth", "19 · margin", "1 · cash", "5 · max order".
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import type { Instrument } from '../src/store/market';
import { walkBook } from '../src/store/pnl';
import { admission, maxSize } from '../src/store/preview';
import {
  bookFills,
  marketMaxSize,
  previewAccount,
  previewEnv,
  type MarketMax,
} from '../src/ui/TicketPreview';
import { TicketPanel } from '../src/ui/Trading';
import { publishedFromWire } from '../src/units';
import { definition, FakeNet, FakeTimers, released } from './fake';

afterEach(cleanup);

const E = '1806048000000000000';
const M2 = {
  fees: {
    linear: { basis: 'notional', makerBps: '-1', takerBps: '5' },
    option: { basis: 'underlyingCapped', cap: '0.125', makerBps: '3', takerBps: '3' },
  },
  margin: { imRate: '0.10', mmRate: '0.05', optFloor: '0.10', optIm: '0.15', rule: 'xynthex-m2/1' },
};
const welcome = {
  type: 'welcome',
  protocol: 1,
  feed: 1,
  heartbeatMs: 0,
  account: 7,
  runId: 'r',
  cashDecimals: 6,
  xyzQuantum: '0.001',
  economics: M2,
};
const sessionInfo = {
  type: 'sessionInfo',
  session: 3,
  account: 7,
  cod: 'on',
  cashDecimals: 6,
  xyzQuantum: '0.001',
};

const PERP = 6;
const OPT = 100;
type Level = { side: string; price: string; qty: string };

/** Asks: 2 at 100.00 and 5 at 101.00 (ticks of 0.01); no bids. */
const ASKS: Level[] = [
  { side: 'ask', price: '10000', qty: '2' },
  { side: 'ask', price: '10100', qty: '5' },
];

/**
 * A ticket on a perpetual or a call (strike 100, contract 0.1) with
 * `levels` in its book, the mark at 100 (the call's at 5), the index at
 * 100 and `collateral` quanta (6 decimals) of cash in the account view.
 */
function ticket(
  kind: 'Perpetual' | 'Option',
  levels: readonly Level[],
  collateral = '1000000000',
  maxQty = '1000',
) {
  const net = new FakeNet();
  const options = { url: 'u', token: 't', socket: net.factory, timers: new FakeTimers() };
  const market = new MarketClient(options);
  const orders = new OrdersClient(options);
  market.start();
  const ms = net.last();
  orders.start();
  const os = net.last();
  ms.open();
  ms.emit(welcome);
  const id = kind === 'Perpetual' ? PERP : OPT;
  ms.emit(
    definition(
      id,
      kind === 'Option' ? 'XYZ-20270105-100-C' : 'XYZ-PERP',
      kind,
      1,
      kind === 'Option'
        ? {
            tick: '0.01',
            lot: '1',
            maxQty,
            contractSize: '0.1',
            expiry: E,
            strike: '100',
            putCall: 'Call',
          }
        : { tick: '0.01', lot: '1', maxQty },
    ),
  );
  market.watchInstrument(id);
  market.watch('reference');
  ms.emit({
    type: 'bookSnapshot',
    ...released(2),
    instrument: id,
    instSeq: '1',
    part: 0,
    lastPart: true,
    levels,
  });
  ms.emit({
    type: 'mark',
    ...released(3),
    instrument: id,
    instSeq: '2',
    eventT: '1',
    value: kind === 'Option' ? '5' : '100',
  });
  ms.emit({
    type: 'refSnapshot',
    ...released(4),
    refSeq: '4',
    index: { eventT: '1', value: '100', stale: false },
    forwards: [],
    fixings: [],
  });
  os.open();
  os.emit(welcome);
  orders.openSession('on');
  os.emit(sessionInfo);
  os.emit({
    type: 'collateral',
    seq: '2',
    t: E,
    cash: collateral,
    xyz: '0',
    equity: collateral,
    collateral,
    im: '0',
    mm: '0',
  });
  render(
    <TicketPanel
      orders={orders}
      instrument={market.store.instrument(id) as Instrument}
      market={market.store}
    />,
  );
  fireEvent.click(screen.getByText('IM · Fee'));
  return { market, orders, ms, os, id };
}

const cell = (label: string) => screen.getByText(label).parentElement?.lastElementChild;
const text = (label: string) => cell(label)?.textContent;
const title = (label: string) => cell(label)?.getAttribute('title');
const qty = (v: string) => {
  fireEvent.change(screen.getByLabelText('quantity'), { target: { value: v } });
};
const limit = (price: string, q: string) => {
  fireEvent.click(screen.getByText('Limit'));
  fireEvent.change(screen.getByLabelText('price'), { target: { value: price } });
  qty(q);
};

describe('86: a market option ticket the book fills in part', () => {
  // One ask of 1 contract at 7.50: a buy of 5 fills 1.
  const ONE: Level[] = [{ side: 'ask', price: '750', qty: '1' }];

  it('shows max loss and break-even for the filled contract, as Limit does for it', () => {
    ticket('Option', ONE);
    fireEvent.click(screen.getByText('Market'));
    qty('5');
    expect(text('Premium (est.)')).toMatch(/^0\.75 USDC {2}1 of 5\. /);
    expect(text('Max loss (long)')).toBe('0.75 USDC');
    expect(text('Break-even at expiry')).toBe('107.50');
    for (const r of ['Max loss (long)', 'Break-even at expiry', 'Est. fee']) {
      expect(title(r)).toMatch(/, for the 1 of 5 the book fills$/);
    }
    // The fee, margin and collateral after are for that contract too.
    const fee = text('Est. fee');
    const im = text('Initial margin (est.)');
    expect(fee).not.toBe('—');
    limit('7.50', '1');
    expect(text('Max loss (long)')).toBe('0.75 USDC');
    expect(text('Break-even at expiry')).toBe('107.50');
    expect(text('Est. fee')).toBe(fee);
    expect(text('Initial margin')).toBe(im);
  });

  it('a short call into one bid: unbounded, with the same note', () => {
    ticket('Option', [{ side: 'bid', price: '700', qty: '1' }]);
    fireEvent.click(screen.getByText('Market'));
    fireEvent.click(screen.getByText('Sell'));
    qty('5');
    expect(text('Max loss (short)')).toBe('Unbounded');
    expect(title('Max loss (short)')).toBe(
      "A short call's loss has no bound, for the 1 of 5 the book fills",
    );
    expect(text('Break-even at expiry')).toBe('107.00');
  });

  it('a full fill has no note in the titles', () => {
    ticket('Option', ONE);
    fireEvent.click(screen.getByText('Market'));
    qty('1');
    expect(text('Max loss (long)')).toBe('0.75 USDC');
    expect(title('Max loss (long)')).toBe('0.750 USDC');
    expect(title('Break-even at expiry')).not.toMatch(/book fills/);
  });

  it('bookFills says it only for a partial walk', () => {
    const i = {
      tick: publishedFromWire('0.01'),
      lot: publishedFromWire('1'),
      contractSize: publishedFromWire('1'),
    };
    const levels = [{ price: 750n, qty: 1n }];
    const part = walkBook(levels, 5n, i);
    const whole = walkBook(levels, 1n, i);
    expect(part && bookFills(part, i)).toBe('for the 1 of 5 the book fills');
    expect(whole && bookFills(whole, i)).toBeNull();
  });
});

describe('N166: max loss and break-even are for what the order opens', () => {
  const BOOK: Level[] = [
    { side: 'bid', price: '700', qty: '1' },
    { side: 'bid', price: '600', qty: '9' },
  ];
  /** The ticket on Sell, with 2 calls held. */
  const long2 = () => {
    const t = ticket('Option', BOOK);
    act(() => {
      t.os.emit({ type: 'position', seq: '3', t: E, instrument: OPT, lots: '2' });
    });
    fireEvent.click(screen.getByText('Sell'));
  };
  const closes = () => {
    expect(text('Max loss')).toBe('—');
    expect(title('Max loss')).toBe('The order only closes the position');
    expect(text('Break-even at expiry')).toBe('—');
  };

  it('none for an order that only closes, limit or market', () => {
    long2();
    limit('7.00', '2');
    closes();
    expect(text('Premium')).toBe('1.40 USDC');
    fireEvent.click(screen.getByText('Market'));
    closes();
  });

  it('for the rest of an order that closes and opens', () => {
    long2();
    limit('7.00', '3');
    expect(text('Max loss (short)')).toBe('Unbounded');
    expect(title('Max loss (short)')).toMatch(/, for the 1 of 3 that open$/);
    expect(text('Break-even at expiry')).toBe('107.00');
    // At market the best bids close first: the third contract sells at 6.00.
    fireEvent.click(screen.getByText('Market'));
    expect(text('Break-even at expiry')).toBe('106.00');
  });

  it('a buy with calls held opens them all', () => {
    long2();
    fireEvent.click(screen.getByText('Buy'));
    limit('7.50', '1');
    expect(text('Max loss (long)')).toBe('0.75 USDC');
  });
});

describe('87: a market max size names the limit that binds', () => {
  const mm = (t: ReturnType<typeof ticket>, side: 'buy' | 'sell' = 'buy') => {
    const env = previewEnv(t.orders.account, t.market.store);
    const acct = previewAccount(t.orders.account);
    const i = t.market.store.instrument(t.id) as Instrument;
    const book = t.market.store.book(t.id);
    return {
      env,
      acct,
      i,
      m: env && acct && marketMaxSize(env, acct, side === 'buy' ? book?.asks : book?.bids, i, side),
    };
  };

  it('the book depth when the margin allows more, with the margin limit in the title', () => {
    // 1,000 USDC: 49 lots of margin at the collar limit the venue reserves
    // at (10% of the mark of 100, and 10.00 of loss each) against 7 in the asks.
    const t = ticket('Perpetual', ASKS);
    fireEvent.click(screen.getByText('Market'));
    expect(text('Max size (est.)')).toBe('7 · book depth');
    const { env, acct, m } = mm(t);
    const x = m as MarketMax;
    expect(x.bound).toBe('book');
    expect(x.qty).toBe(7n);
    // The best ask, 100.00, plus the collar of 1,000 ticks (QA N40), and
    // the largest size admitted there.
    expect(x.limit).toBe(11000n);
    const order = { instrument: PERP, side: 'buy' as const, price: 11000n };
    expect(x.admitted).toBe(env && acct && maxSize(env, acct, order, 1000n));
    expect(x.admitted).toBe(49n);
    const ok = (n: bigint) => {
      const a = env && acct && admission(env, acct, { ...order, qty: n });
      return typeof a === 'object' && a !== null && a.admitted;
    };
    expect(ok(x.admitted)).toBe(true);
    expect(ok(x.admitted + 1n)).toBe(false);
    expect(title('Max size (est.)')).toBe(
      `The largest size the venue would admit now and the book can fill: what the live asks hold binds. The asks hold 7; the margin admits ${x.admitted.toString()}, at the limit the venue gives a market order now, 110.00 (the best ask plus 1,000 ticks). A market order's unfilled rest is cancelled`,
    );
  });

  it('the margin when it allows less than the book holds', () => {
    // 25 USDC: one lot at the collar limit (20.05 with its fee).
    ticket('Perpetual', ASKS, '25000000');
    fireEvent.click(screen.getByText('Market'));
    expect(text('Max size (est.)')).toBe('1 · margin, 1% kept');
    expect(title('Max size (est.)')).toMatch(
      /: the margin binds\. The asks hold 7; the margin admits 1,/,
    );
  });

  it('the max order size when it is below both', () => {
    ticket('Perpetual', ASKS, '1000000000', '5');
    fireEvent.click(screen.getByText('Market'));
    expect(text('Max size (est.)')).toBe('5 · max order');
    expect(title('Max size (est.)')).toMatch(
      /: the max order size \(5\) binds\. The asks hold 7; the account admits up to the max order size \(5\),/,
    );
  });

  it('the cash for a long option buy the cash pays', () => {
    // 2 USDC; each contract reserves 1.50 (5.00 and the collar's 10.00, by
    // 0.1) and its fee, whatever it fills at.
    ticket(
      'Option',
      [
        { side: 'ask', price: '500', qty: '2' },
        { side: 'ask', price: '510', qty: '5' },
      ],
      '2000000',
    );
    fireEvent.click(screen.getByText('Market'));
    expect(text('Max size (est.)')).toBe('1 · cash, 1% kept');
    expect(title('Max size (est.)')).toMatch(/: the cash binds\./);
  });

  it('names the cash in the title when the book binds a cash-funded buy', () => {
    // 5 USDC reserve three contracts at 1.50, against asks of 3.
    ticket(
      'Option',
      [
        { side: 'ask', price: '500', qty: '2' },
        { side: 'ask', price: '510', qty: '1' },
      ],
      '5000000',
    );
    fireEvent.click(screen.getByText('Market'));
    expect(text('Max size (est.)')).toBe('3 · book depth');
    expect(title('Max size (est.)')).toMatch(/The asks hold 3; the cash admits 3,/);
  });

  it('is null with nothing to walk', () => {
    const t = ticket('Perpetual', ASKS);
    expect(mm(t, 'sell').m).toBeNull();
  });

  it('keeps one row of the same shape as the depth changes: only the number changes', () => {
    const t = ticket('Perpetual', ASKS, '10000000000');
    fireEvent.click(screen.getByText('Market'));
    const v = cell('Max size (est.)') as HTMLElement;
    const group = screen.getByRole('group', { name: 'pre-trade preview' });
    const rows = group.children.length;
    const why = v.lastElementChild as HTMLElement;
    expect(why.textContent).toBe(' · book depth');
    for (const [n, q] of [
      [3, '10'],
      [4, '88'],
      [5, '100'],
    ] as const) {
      act(() => {
        t.ms.emit({
          type: 'bookSnapshot',
          ...released(10 + n),
          instrument: PERP,
          instSeq: String(n),
          part: 0,
          lastPart: true,
          levels: [{ side: 'ask', price: '10000', qty: q }],
        });
      });
      expect(text('Max size (est.)')).toBe(`${q} · book depth`);
      expect(cell('Max size (est.)')).toBe(v);
      expect(group.children.length).toBe(rows);
    }
  });
});
