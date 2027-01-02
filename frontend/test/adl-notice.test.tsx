// @vitest-environment jsdom
// The notice of an auto-deleveraging (ADL) close: what the venue closed, at
// what price, what it cancelled and that a hedge may be open, kept until the
// owner dismisses it: with an order session or the account view alone,
// after a reload and in the next run.
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import { forgetAdl } from '../src/store/adlBook';
import { AdlNotice } from '../src/ui/AdlNotice';
import { App } from '../src/ui/App';
import { definition, FakeNet, FakeTimers } from './fake';

beforeEach(() => {
  window.localStorage.clear();
});
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  history.replaceState(null, '', '#');
});

const E = '1806048000000000000';
const welcome = (runId: string, account = 7) => ({
  type: 'welcome',
  protocol: 1,
  feed: 1,
  heartbeatMs: 0,
  account,
  runId,
  cashDecimals: 6,
  xyzQuantum: '0.001',
});
/** 3.00 of a long perpetual at 1,003.42, 2.00 left. */
const adl = (acctSeq: number, extra: object = {}) => ({
  type: 'adlClose',
  acctSeq: String(acctSeq),
  seq: String(100 + acctSeq),
  index: 0,
  t: E,
  session: 0,
  replayed: false,
  instrument: 42,
  side: 'buy',
  lots: '300',
  position: '200',
  cash: '3010260000',
  atMark: true,
  ...extra,
});

/** Clients of account 7 in `run`, the order session open or the account view alone. */
function connect({ run = 'run-1', account = 7, session = false, defined = true } = {}) {
  const net = new FakeNet();
  const options = { url: 'u', token: 't', socket: net.factory, timers: new FakeTimers() };
  const market = new MarketClient(options);
  const orders = new OrdersClient(options);
  market.start();
  const ms = net.last();
  orders.start();
  const os = net.last();
  ms.open();
  ms.emit(welcome(run, account));
  market.watch('definitions');
  const define = () => {
    ms.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
    ms.emit(definition(45, 'XYZ-20270326', 'Future', 2, { expiry: '1806048000000000000' }));
    for (let n = 1; n <= 8; n++) ms.emit(definition(50 + n, `XYZ-F${String(n)}`, 'Future', 2 + n));
  };
  if (defined) define();
  os.open();
  os.emit(welcome(run, account));
  if (session) {
    orders.openSession('off');
    os.emit({
      type: 'sessionInfo',
      session: 3,
      account,
      cod: 'off',
      cashDecimals: 6,
      xyzQuantum: '0.001',
    });
  }
  const emit = (...frames: object[]) => {
    act(() => {
      for (const f of frames) os.emit(f);
    });
  };
  return { market, orders, emit, define };
}
const show = (c: ReturnType<typeof connect>) =>
  render(<AdlNotice orders={c.orders} market={c.market.store} />);

const live = () => screen.getByRole('status', { name: 'positions closed by auto-deleveraging' });
const lead = () => live().querySelector('strong')?.textContent;
const items = () => screen.queryAllByRole('listitem').map((x) => x.textContent);
const dismiss = () => {
  fireEvent.click(screen.getByRole('button', { name: 'Dismiss' }));
};
const ONE =
  'Auto-deleveraging (ADL) closed 3.00 of your XYZ-PERP long at 1,003.42, the mark price; 2.00 left.';

describe('the words of an ADL close', () => {
  it.each([true, false])(
    'says what, how much, the price and what it did (session %s)',
    (session) => {
      const c = connect({ session });
      show(c);
      expect(live().textContent).toBe('');
      expect(screen.queryByRole('button')).toBeNull();
      c.emit(adl(1));
      expect(lead()).toBe(ONE);
      expect(live().textContent).toContain(
        'Any open orders you had on XYZ-PERP were cancelled. If this position was a hedge, the rest of your portfolio may now be unhedged: check your positions.',
      );
    },
  );

  it('fills a live region that was already there, with the button outside it', () => {
    const c = connect();
    show(c);
    const region = live();
    c.emit(adl(1));
    expect(live()).toBe(region);
    expect(screen.getByRole('region', { name: 'auto-deleveraging' }).contains(region)).toBe(true);
    expect(region.contains(screen.getByRole('button', { name: 'Dismiss' }))).toBe(false);
  });

  it('a price that is not the mark says so, and a position closed in full', () => {
    const c = connect();
    show(c);
    // A short pays: the cash is negative.
    c.emit(adl(1, { side: 'sell', position: '0', cash: '-2990100000', atMark: false }));
    expect(lead()).toBe(
      'Auto-deleveraging (ADL) closed 3.00 of your XYZ-PERP short at 996.70, not the mark price; none left.',
    );
  });

  it('closes of the same position are one line: the quantity, the average, what is left at the end', () => {
    const c = connect();
    show(c);
    c.emit(adl(1), adl(2, { lots: '100', position: '100', cash: '999420000', atMark: false }));
    // 4,009.68 USDC over 4.00.
    expect(lead()).toBe(
      'Auto-deleveraging (ADL) closed 4.00 of your XYZ-PERP long at 1,002.42 on average, partly at the mark price; 1.00 left.',
    );
    expect(items()).toEqual([]);
  });

  it('several positions are a list, the last one closed first', () => {
    const c = connect();
    show(c);
    c.emit(adl(1), adl(2, { instrument: 45, position: '0' }));
    expect(lead()).toBe(
      'Auto-deleveraging (ADL) closed all or part of 2 of your positions. Last: 3.00 of your XYZ-20270326 long.',
    );
    expect(items()).toEqual([
      'XYZ-20270326 long: 3.00 at 1,003.42, the mark price; none left',
      'XYZ-PERP long: 3.00 at 1,003.42, the mark price; 2.00 left',
    ]);
    expect(live().textContent).toContain(
      'orders you had on these instruments were cancelled. If one of these positions was a hedge,',
    );
  });

  it('more than five: a button shows all of them and folds them again (QA N267)', () => {
    const c = connect();
    show(c);
    const closes = (from: number, to: number) =>
      Array.from({ length: to - from + 1 }, (_, k) => adl(from + k, { instrument: 50 + from + k }));
    c.emit(...closes(1, 5));
    expect(items()).toHaveLength(5);
    expect(screen.queryByRole('button', { name: /^Show/ })).toBeNull();
    c.emit(...closes(6, 7));
    const all = screen.getByRole('button', { name: 'Show all 7' });
    expect(items()).toHaveLength(5);
    expect(live().textContent).not.toContain('Account events');
    expect(live().contains(all)).toBe(false);
    expect(all.getAttribute('aria-expanded')).toBe('false');
    const list = screen.getByRole('group', { name: 'closed positions' });
    expect(all.getAttribute('aria-controls')).toBe(list.id);
    expect(list.hasAttribute('tabindex')).toBe(false);

    all.focus();
    fireEvent.click(all);
    expect(items().map((x) => x.split(' ')[0])).toEqual(
      [7, 6, 5, 4, 3, 2, 1].map((n) => `XYZ-F${String(n)}`),
    );
    expect(all.getAttribute('aria-expanded')).toBe('true');
    expect(all.textContent).toBe('Show fewer');
    expect(document.activeElement).toBe(all);
    // It scrolls, so the keyboard has to reach it.
    expect(list.tabIndex).toBe(0);
    // Another close leaves it open, with the focus where it was.
    c.emit(...closes(8, 8));
    expect(items()).toHaveLength(8);
    expect(document.activeElement).toBe(all);

    fireEvent.click(all);
    expect(items()).toHaveLength(5);
    expect(all.textContent).toBe('Show all 8');
    expect(document.activeElement).toBe(all);

    // Dismissed while open, the next notice starts folded.
    fireEvent.click(all);
    dismiss();
    c.emit(...closes(1, 7).map((x, k) => ({ ...x, acctSeq: String(20 + k) })));
    expect(items()).toHaveLength(5);
    screen.getByRole('button', { name: 'Show all 7' });
  });

  it('the status says how many and the last one; the list is out of it (QA N268)', () => {
    const c = connect();
    show(c);
    const close = (n: number, extra: object = {}) => adl(n, { instrument: 50 + n, ...extra });
    c.emit(...[1, 2, 3, 4, 5, 6].map((n) => close(n)));
    const said = (count: number, last: string) =>
      `Auto-deleveraging (ADL) closed all or part of ${String(count)} of your positions. Last: ${last}.`;
    expect(lead()).toBe(said(6, '3.00 of your XYZ-F6 long'));
    expect(live().contains(screen.getByRole('group', { name: 'closed positions' }))).toBe(false);
    expect(live().getAttribute('aria-atomic')).toBe('false');

    const changes = new MutationObserver(() => undefined);
    changes.observe(live(), {
      subtree: true,
      childList: true,
      characterData: true,
      attributes: true,
    });
    fireEvent.click(screen.getByRole('button', { name: 'Show all 6' }));
    expect(items()).toHaveLength(6);
    fireEvent.click(screen.getByRole('button', { name: 'Show fewer' }));
    fireEvent.click(screen.getByRole('button', { name: 'Show all 6' }));
    expect(changes.takeRecords()).toEqual([]);

    // A new position, and more of one already listed: the first sentence alone changes.
    const heard = () => changes.takeRecords().map((r) => r.target.textContent);
    c.emit(close(7));
    expect(heard()).toEqual([said(7, '3.00 of your XYZ-F7 long')]);
    c.emit(close(8, { instrument: 57, lots: '100', cash: '1003420000' }));
    expect(heard()).toEqual([said(7, '4.00 of your XYZ-F7 long')]);
    changes.disconnect();
  });

  it('a hedged account: each leg is a position, and the net is not said of a leg', () => {
    const c = connect();
    show(c);
    c.emit(
      adl(1, { positionSide: 'long', position: '-100' }),
      adl(2, { positionSide: 'short', side: 'sell', position: '200', cash: '-3010260000' }),
    );
    expect(items()).toEqual([
      'XYZ-PERP short: 3.00 at 1,003.42, the mark price',
      'XYZ-PERP long: 3.00 at 1,003.42, the mark price',
    ]);
    expect(live().textContent).toContain('orders you had on XYZ-PERP were cancelled');
  });

  it('adds up more closes than the lists of events keep', () => {
    const c = connect();
    show(c);
    c.emit(...Array.from({ length: 120 }, (_, n) => adl(n + 1)));
    expect(lead()).toMatch(
      /closed 360\.00 of your XYZ-PERP long at 1,003\.42 on average, the mark/,
    );
  });

  it('waits for the definition of its instrument', () => {
    const c = connect({ defined: false });
    show(c);
    c.emit(adl(1));
    expect(live().textContent).toBe('');
    act(() => {
      c.define();
    });
    expect(lead()).toBe(ONE);
  });
});

describe('it stays until it is dismissed', () => {
  it('a reload with no order session shows it again, with nothing replayed', () => {
    const c = connect();
    const page = show(c);
    c.emit(adl(1));
    page.unmount();
    show(connect());
    expect(lead()).toBe(ONE);
  });

  it('a reload with an order session adds nothing twice from the replay', () => {
    const c = connect({ session: true });
    const page = show(c);
    c.emit(adl(1));
    page.unmount();
    const again = connect({ session: true });
    show(again);
    again.emit(adl(1, { replayed: true }));
    expect(lead()).toBe(ONE);
  });

  it('dismissed, the replay does not bring it back; a later close shows alone', () => {
    const c = connect({ session: true });
    const page = show(c);
    c.emit(adl(2));
    dismiss();
    expect(live().textContent).toBe('');
    expect(screen.queryByRole('button')).toBeNull();
    page.unmount();
    const again = connect({ session: true });
    show(again);
    again.emit(adl(2, { replayed: true }));
    expect(live().textContent).toBe('');
    // One this browser never showed is shown, although it is older.
    again.emit(adl(1, { replayed: true, lots: '100', position: '500', cash: '1003420000' }));
    expect(lead()).toMatch(/closed 1\.00 of your XYZ-PERP long .*; 5\.00 left/);
  });

  it('goes on in the next run, where the reports and the instruments are numbered again', () => {
    const c = connect();
    const page = show(c);
    c.emit(adl(1));
    page.unmount();
    const next = connect({ run: 'run-2' });
    show(next);
    expect(lead()).toBe(ONE);
    next.emit(adl(1, { lots: '200', position: '0', cash: '2006840000' }));
    expect(lead()).toMatch(/closed 5\.00 of your XYZ-PERP long at 1,003\.42 on average.*none left/);
  });

  it('is the account’s own, and a logout removes it but remembers what was dismissed', () => {
    const c = connect();
    const page = show(c);
    c.emit(adl(1));
    page.unmount();
    const other = show(connect({ account: 8 }));
    expect(live().textContent).toBe('');
    other.unmount();
    const back = show(connect());
    dismiss();
    back.unmount();
    const third = connect();
    const last = show(third);
    third.emit(adl(1, { replayed: true }), adl(2));
    expect(lead()).toBe(ONE);
    last.unmount();
    act(() => {
      forgetAdl(7);
    });
    expect(window.localStorage.getItem('xynthex.adl.7')).toBe(
      JSON.stringify({ open: [], done: ['run-1:1'] }),
    );
    const after = connect({ session: true });
    show(after);
    after.emit(adl(1, { replayed: true }));
    expect(live().textContent).toBe('');
  });

  it('dismissed in one tab, it goes in the other', () => {
    const c = connect();
    show(c);
    c.emit(adl(1));
    const key = 'xynthex.adl.7';
    window.localStorage.setItem(key, JSON.stringify({ open: [], done: ['run-1:1'] }));
    act(() => {
      window.dispatchEvent(new StorageEvent('storage', { key }));
    });
    expect(live().textContent).toBe('');
  });

  it('works for the page where storage is refused, and drops text that is not ours', () => {
    window.localStorage.setItem('xynthex.adl.9', '{"open":["[1]","x"],"done":[]}');
    const c = connect({ account: 9 });
    const page = show(c);
    expect(live().textContent).toBe('');
    page.unmount();
    window.localStorage.clear();
    const refuse = () => {
      throw new Error('refused');
    };
    vi.spyOn(Storage.prototype, 'getItem').mockImplementation(refuse);
    vi.spyOn(Storage.prototype, 'setItem').mockImplementation(refuse);
    show(c);
    c.emit(adl(1));
    expect(lead()).toBe(ONE);
    dismiss();
    expect(live().textContent).toBe('');
  });
});

describe('on the page', () => {
  it('is on every screen, and Dismiss leaves the focus on the screen’s heading', () => {
    for (const [hash, heading] of [
      ['#i=42', 'Trade'],
      ['#i=42&v=portfolio', 'Portfolio'],
    ] as const) {
      window.localStorage.clear();
      history.replaceState(null, '', hash);
      const c = connect();
      const page = render(<App market={c.market} orders={c.orders} />);
      c.emit(adl(1));
      expect(lead()).toBe(ONE);
      dismiss();
      expect(live().textContent).toBe('');
      expect(document.activeElement?.tagName).toBe('H1');
      expect(document.activeElement?.textContent).toBe(heading);
      page.unmount();
    }
  });
});
