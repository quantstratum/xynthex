// @vitest-environment jsdom
// QA round 11 (live 1.0.5): the order ticket's warnings. A stop already
// across the level says so first, and prices its child near the market,
// not at the level it has passed (63); a limit far from the mark warns
// under Send and asks before it goes, over the rows above Send so nothing
// moves (64); the side and type rows stay where they are in Limit, Market
// and Stop (65).
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import type { Instrument } from '../src/store/market';
import type { Ticks } from '../src/units';
import { farPriceNote, FAR_PERCENT, TicketPanel } from '../src/ui/Trading';
import styles from '../src/ui/Trading.module.css';
import { acrossShort, acrossText, fillNear } from '../src/ui/triggerCross';
import ui from '../src/ui/ui.module.css';
import { definition, FakeNet, FakeTimers, SEND } from './fake';

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

const css = (f: string) => readFileSync(join(process.cwd(), 'src/ui', f), 'utf8');
/** One CSS rule's body, by its exact selector. */
const ruleOf = (src: string, selector: string): string => {
  const at = src.indexOf(`${selector} {`);
  return at < 0 ? '' : src.slice(at, src.indexOf('}', at));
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
};

/**
 * XYZ-PERP (42) at tick 0.01 as the QA saw it: the book at 1,008.00 /
 * 1,008.10, the mark 1,009.00 and (unless `trades` is false) the last
 * trade at 1,008.00; an order session open.
 */
function trading(trades = true) {
  const net = new FakeNet();
  const timers = new FakeTimers();
  const options = { url: 'u', token: 't', socket: net.factory, timers };
  const market = new MarketClient(options);
  const orders = new OrdersClient(options);
  market.start();
  const ms = net.last();
  orders.start();
  const os = net.last();
  ms.open();
  ms.emit(welcome);
  ms.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1, { tick: '0.01' }));
  market.watchInstrument(42);
  let feed = 2;
  let seq = 1;
  const at = () => {
    const f = feed++;
    return {
      feedSeq: String(f),
      releaseT: String(f * 1000),
      instrument: 42,
      instSeq: String(seq++),
    };
  };
  ms.emit({
    type: 'bookSnapshot',
    ...at(),
    part: 0,
    lastPart: true,
    levels: [
      { side: 'bid', price: '100800', qty: '500' },
      { side: 'ask', price: '100810', qty: '500' },
    ],
  });
  ms.emit({ type: 'mark', ...at(), eventT: '4', value: '1009' });
  if (trades) {
    ms.emit({
      type: 'trade',
      ...at(),
      eventT: '5',
      tradeId: '1',
      price: '100800',
      qty: '100',
      takerSide: 'bid',
    });
  }
  os.open();
  os.emit(welcome);
  orders.openSession('on');
  os.emit({
    type: 'sessionInfo',
    session: 3,
    account: 7,
    cod: 'on',
    cashDecimals: 6,
    xyzQuantum: '0.001',
  });
  const instrument = market.store.instrument(42) as Instrument;
  return { market: market.store, orders, os, instrument };
}

function ticket(trades = true) {
  const t = trading(trades);
  render(<TicketPanel orders={t.orders} instrument={t.instrument} market={t.market} />);
  return t;
}

const newOrders = (os: { sent: unknown[] }) =>
  os.sent.filter((m) => (m as { type: string }).type === 'newOrder');

/** The order ticket's own children, as tag and role: what can change its height. */
const shape = (form: HTMLElement) =>
  [...form.children].map((c) => `${c.tagName}:${c.getAttribute('role') ?? ''}`).join(' ');

describe('63: a stop already across says so first and prices its child near the market', () => {
  const buyStop = (level: string) => {
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }));
    fireEvent.change(screen.getByLabelText('trigger price'), { target: { value: level } });
    fireEvent.change(screen.getByLabelText('trigger quantity'), { target: { value: '1' } });
    return screen.getByRole('group', { name: 'trigger preview' });
  };

  it('Buy, stop market at 900 with the last at 1,008: the warning first, in the sell colour', () => {
    ticket();
    const preview = buyStop('900');
    const warning = preview.firstElementChild as HTMLElement;
    expect(warning.tagName).toBe('STRONG');
    expect(warning.getAttribute('role')).toBe('alert');
    expect(warning.className).toContain(ui.sell);
    expect(warning.textContent.trim()).toBe(`${acrossShort('last')}.`);
    // Fills near the last trade, not at the level it has passed; the
    // order itself is in the fields and the title only (QA 67b).
    expect(preview.textContent).toMatch(
      /^\s*Already across: fires on next trade\.≈ 1,008\.00 USDC$/,
    );
    expect(preview.textContent).not.toContain('900.00 USDC');
    // The title has all of it, the warning first.
    const title = preview.getAttribute('title') ?? '';
    expect(
      title.startsWith(`${acrossText('last')}. Market order at last ≥ 900.00 (now 1,008.00)`),
    ).toBe(true);
    expect(title).toContain('child about 1,008.00 USDC near the last trade 1,008.00.');
  });

  it('not across: no warning, the child at its level', () => {
    ticket();
    const preview = buyStop('1100');
    expect(within(preview).queryByRole('alert')).toBeNull();
    expect(preview.textContent).toMatch(/≈ 1,100\.00 USDC$/);
    expect(preview.getAttribute('title')).toMatch(/child about 1,100\.00 USDC at the level\.$/);
  });

  it('with no trade yet the child is priced near the mark, on the side’s worse tick', () => {
    const { market, instrument } = trading(false);
    expect(fillNear(market, instrument, true)).toEqual({ at: 100900n, what: 'mark' });
    const withTrade = trading();
    expect(fillNear(withTrade.market, withTrade.instrument, true)).toEqual({
      at: 100800n,
      what: 'last',
    });
  });

  it('the short warning fits the narrowest ticket line (312 px): at most 46 characters', () => {
    for (const s of ['last', 'mark', 'index'] as const) {
      expect(acrossShort(s).length).toBeLessThanOrEqual(46);
      expect(acrossText(s).startsWith('Already across')).toBe(true);
    }
  });
});

describe('64: a limit far from the market warns and asks before it goes', () => {
  it('more than 5% from the mark: beyond the price band on the side that takes, away on the other', () => {
    const { market, instrument: i } = trading();
    expect(FAR_PERCENT).toBe(5n);
    const far = (price: number, side: 'buy' | 'sell') =>
      farPriceNote(i, BigInt(price) as Ticks, side, market);
    expect(far(150000, 'buy')).toEqual({
      text: 'Rejected above 1,059.45, where the price band ends',
      short: 'Beyond the price band (1,059.45)',
      detail: '1,500.00 against the mark 1,009.00, 48.7% through the market',
      through: true,
      ask: true,
    });
    expect(far(70000, 'buy')?.text).toBe('Limit 30.6% away from the market');
    expect(far(150000, 'sell')?.text).toBe('Limit 48.7% away from the market');
    expect(far(70000, 'sell')?.text).toBe('Rejected below 958.55, where the price band ends');
    // 5% exactly is inside the band, and said without asking; a tick past it is beyond.
    expect(far(105945, 'buy')).toMatchObject({
      text: 'Limit 5.0% through the market: fills like a market order',
      ask: false,
    });
    expect(far(105946, 'buy')).toMatchObject({
      text: 'Rejected above 1,059.45, where the price band ends',
      ask: true,
    });
    expect(far(100800, 'buy')).toBeNull();
  });

  it('Buy Limit 1500 with the mark at 1,009: the warning on the kept line under Send, nothing moves', () => {
    const { os } = ticket();
    const form = screen.getByRole('form', { name: 'order ticket' });
    const note = form.querySelector(`.${styles.sendNote}`) as HTMLElement;
    // Before a quantity, why Send cannot send yet; no warning.
    expect(note.textContent).toBe('Enter a quantity');
    expect(note.className).toContain(styles.oneLine);
    const before = shape(form);
    const price = screen.getByLabelText<HTMLInputElement>('price');
    fireEvent.change(price, { target: { value: '1500' } });
    fireEvent.change(screen.getByLabelText('quantity'), { target: { value: '1' } });
    // The same line, not one added under the price.
    expect(form.querySelector(`.${styles.sendNote}`)).toBe(note);
    expect(note.textContent.trim()).toBe('Rejected above 1,059.45, where the price band ends');
    expect(note.getAttribute('title')).toBe(
      'Rejected above 1,059.45, where the price band ends (1,500.00 against the mark 1,009.00, 48.7% through the market)',
    );
    expect(note.firstElementChild?.className).toContain(ui.sell);
    expect(
      document.getElementById(price.getAttribute('aria-describedby') ?? '')?.parentElement,
    ).toBe(note);
    expect(shape(form)).toBe(before);

    // Send asks first: over the rows above Send, the safe answer focused.
    fireEvent.click(screen.getByRole('button', { name: SEND }));
    expect(newOrders(os)).toHaveLength(0);
    const ask = screen.getByRole('alertdialog', { name: 'Send the order anyway' });
    expect(ask.className).toContain(styles.confirmOver);
    expect(ask.parentElement?.className).toContain(ui.stickySubmit);
    expect(ask.textContent).toContain('Rejected above 1,059.45, where the price band ends.');
    expect(ask.textContent).toContain('1,500.00 against the mark 1,009.00');
    expect(document.activeElement).toBe(within(ask).getByRole('button', { name: 'Edit price' }));
    expect(shape(form)).toBe(before);

    // Escape goes back to the price.
    fireEvent.keyDown(ask, { key: 'Escape' });
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(document.activeElement).toBe(price);
    // Edit price too.
    fireEvent.click(screen.getByRole('button', { name: SEND }));
    fireEvent.click(screen.getByRole('button', { name: 'Edit price' }));
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(document.activeElement).toBe(price);
    expect(newOrders(os)).toHaveLength(0);
    // Send anyway sends it as typed.
    fireEvent.click(screen.getByRole('button', { name: SEND }));
    fireEvent.click(screen.getByRole('button', { name: 'Send anyway' }));
    expect(newOrders(os)).toHaveLength(1);
    expect(newOrders(os)[0]).toMatchObject({ side: 'buy', ordType: 'limit', price: '150000' });
  });

  it('a limit within 5% sends at once; the line only says it fills like a market order', () => {
    const { os } = ticket();
    fireEvent.change(screen.getByLabelText('price'), { target: { value: '1050' } });
    fireEvent.change(screen.getByLabelText('quantity'), { target: { value: '1' } });
    const form = screen.getByRole('form', { name: 'order ticket' });
    expect(form.querySelector(`.${styles.sendNote}`)?.textContent.trim()).toBe(
      'Limit 4.1% through the market: fills like a market order',
    );
    fireEvent.click(screen.getByRole('button', { name: SEND }));
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(newOrders(os)).toHaveLength(1);
  });

  it('the Stop tab asks over the rows above Place too', () => {
    const { os } = ticket();
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }));
    fireEvent.change(screen.getByLabelText('trigger price'), { target: { value: '900' } });
    fireEvent.change(screen.getByLabelText('trigger quantity'), { target: { value: '1' } });
    fireEvent.submit(screen.getByRole('form', { name: 'stop orders' }));
    const ask = screen.getByRole('alertdialog', { name: 'Place stop market anyway' });
    expect(ask.className).toContain(styles.confirmOver);
    expect(ask.parentElement?.className).toContain(ui.stickySubmit);
    expect(os.sent.some((m) => (m as { type: string }).type === 'placeTrigger')).toBe(false);
  });

  it('the confirm is out of the flow, opaque, and the line keeps its height', () => {
    const t = css('Trading.module.css');
    const over = ruleOf(t, '.confirm.confirmOver');
    expect(over).toMatch(/position: absolute;/);
    expect(over).toMatch(/bottom: calc\(100% \+ 6px\);/);
    expect(over).toMatch(/var\(--bg-panel\)/);
    expect(ruleOf(t, '.sendNote')).toMatch(/\sheight: 14px;/);
  });
});

describe('65: the side and type rows stay put in Limit, Market and Stop', () => {
  it('the Stop tab keeps the height the ticket had in Limit or Market', () => {
    // jsdom lays nothing out: the order ticket is 350 px with its fields,
    // 86 px (side and type rows) when the Stop form is under it.
    vi.spyOn(HTMLFormElement.prototype, 'getBoundingClientRect').mockImplementation(function (
      this: HTMLFormElement,
    ) {
      const h =
        this.getAttribute('aria-label') !== 'order ticket'
          ? 0
          : this.querySelector('input[aria-label="price"]') !== null
            ? 350
            : 86;
      return { height: h, width: 0, top: 0, left: 0, right: 0, bottom: h, x: 0, y: 0 } as DOMRect;
    });
    ticket();
    const stopTab = screen.getByRole('form', { name: 'stop orders', hidden: true })
      .parentElement as HTMLElement;
    expect(stopTab.className).toContain(styles.stopsTab);
    expect(stopTab.style.minHeight).toBe('');
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }));
    expect(stopTab.style.minHeight).toBe('264px');
    // A second click on Stop measures nothing new.
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }));
    expect(stopTab.style.minHeight).toBe('264px');
    fireEvent.click(screen.getByRole('button', { name: 'Market' }));
    expect(stopTab.style.minHeight).toBe('');
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }));
    expect(stopTab.style.minHeight).toBe('264px');
  });

  it('the height kept is the whole tab, padding included', () => {
    expect(ruleOf(css('Trading.module.css'), '.stopsTab')).toMatch(/box-sizing: border-box;/);
  });
});
