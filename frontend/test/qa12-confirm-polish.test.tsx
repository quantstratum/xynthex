// @vitest-environment jsdom
// QA round 12 (live 1.0.6): the order ticket's confirms. A ticket's
// confirm is compact, one line and its buttons, so it never covers the
// price or the quantity (66); the far limit's line under Send says the
// value the confirm asks about (67a); the Stop tab's preview line shows
// the warning and the amount whole (67b); Send or Enter again while the
// confirm is open gives it the focus again (67c).
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import type { Instrument } from '../src/store/market';
import { TicketPanel } from '../src/ui/Trading';
import styles from '../src/ui/Trading.module.css';
import { acrossShort, acrossText } from '../src/ui/triggerCross';
import ui from '../src/ui/ui.module.css';
import { definition, FakeNet, FakeTimers, SEND } from './fake';

afterEach(() => {
  cleanup();
});

const css = readFileSync(join(process.cwd(), 'src/ui/Trading.module.css'), 'utf8');
/** One CSS rule's body, by its exact selector. */
const ruleOf = (selector: string): string => {
  const at = css.indexOf(`${selector} {`);
  return at < 0 ? '' : css.slice(at, css.indexOf('}', at));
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
 * The ticket for XYZ-PERP (42) at tick 0.01: the book at 1,008.00 /
 * 1,008.10, the mark 1,009.00, the last trade at 1,008.00, a session
 * open. `mark` moves the mark.
 */
function ticket() {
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
  let eventT = 4;
  const mark = (value: string) => {
    ms.emit({ type: 'mark', ...at(), eventT: String(eventT++), value });
  };
  mark('1009');
  ms.emit({
    type: 'trade',
    ...at(),
    eventT: String(eventT++),
    tradeId: '1',
    price: '100800',
    qty: '100',
    takerSide: 'bid',
  });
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
  render(<TicketPanel orders={orders} instrument={instrument} market={market.store} />);
  return { os, mark };
}

const newOrders = (os: { sent: unknown[] }) =>
  os.sent.filter((m) => (m as { type: string }).type === 'newOrder');

/** Buy Limit 1500 x 1 with the mark at 1,009 (48.7% through), and Send: the confirm. */
function farAsk() {
  const t = ticket();
  fireEvent.change(screen.getByLabelText('price'), { target: { value: '1500' } });
  fireEvent.change(screen.getByLabelText('quantity'), { target: { value: '1' } });
  fireEvent.click(screen.getByRole('button', { name: SEND }));
  return { ...t, ask: screen.getByRole('alertdialog', { name: 'Send the order anyway' }) };
}

const sendNote = () =>
  screen
    .getByRole('form', { name: 'order ticket' })
    .querySelector(`.${styles.sendNote}`) as HTMLElement;

/** A Stop market at 900 (the last at 1,008: already across), quantity 1. */
function crossedStop() {
  fireEvent.click(screen.getByRole('button', { name: 'Stop' }));
  fireEvent.change(screen.getByLabelText('trigger price'), { target: { value: '900' } });
  fireEvent.change(screen.getByLabelText('trigger quantity'), { target: { value: '1' } });
}

describe('66: a ticket confirm is compact and never covers the price or the quantity', () => {
  it('the far limit confirm: one line, the buttons under it, the detail in its title', () => {
    const { ask } = farAsk();
    expect(ask.className).toContain(styles.confirmOver);
    expect(ask.className).not.toContain(styles.confirmRow);
    const [line, actions] = [...ask.children] as HTMLElement[];
    expect(ask.children).toHaveLength(2);
    expect(line?.className).toContain(styles.oneLine);
    // One short line on screen: no detail lines under it.
    expect(line?.querySelector('strong')?.textContent).toBe('Beyond the price band (1,059.45).');
    expect(ask.querySelector(`.${styles.confirmLine}`)).toBeNull();
    // The whole sentence and the detail: in the title, and for a screen reader.
    expect(line?.title).toBe(
      'Rejected above 1,059.45, where the price band ends.\n1,500.00 against the mark 1,009.00, 48.7% through the market',
    );
    const hidden = line?.querySelector(`.${ui.srOnly}`);
    expect(hidden?.textContent).toContain('where the price band ends.');
    expect(hidden?.textContent).toContain('1,500.00 against the mark 1,009.00');
    expect(
      within(actions as HTMLElement)
        .getAllByRole('button')
        .map((b) => b.textContent),
    ).toEqual(['Edit price', 'Send anyway']);
  });

  it('the Stop tab confirm: one row over its options, the preview line above it stays', () => {
    const { os } = ticket();
    crossedStop();
    fireEvent.submit(screen.getByRole('form', { name: 'stop orders' }));
    const ask = screen.getByRole('alertdialog', { name: 'Place stop market anyway' });
    expect(ask.className).toContain(styles.confirmOver);
    expect(ask.className).toContain(styles.confirmRow);
    const line = ask.firstElementChild as HTMLElement;
    expect(line.querySelector('strong')?.textContent).toBe('Already across.');
    expect(line.title).toBe(`${acrossText('last')}.\nlast 1,008.00 now, level 900.00`);
    expect(screen.getByRole('group', { name: 'trigger preview' })).toBeTruthy();
    expect(os.sent.some((m) => (m as { type: string }).type === 'placeTrigger')).toBe(false);
  });

  it('N167: closes when the order it asked about changes: its side, or what it watches', () => {
    ticket();
    const ask = () => {
      fireEvent.submit(screen.getByRole('form', { name: 'stop orders' }));
      expect(screen.queryByRole('alertdialog')).toBeTruthy();
    };
    crossedStop();
    ask();
    fireEvent.change(screen.getByLabelText('trigger source'), { target: { value: 'mark' } });
    expect(screen.queryByRole('alertdialog')).toBeNull();
    ask();
    fireEvent.click(screen.getByText(/^Sell/));
    expect(screen.queryByRole('alertdialog')).toBeNull();
    // Back on the side it asked about: not asked again by itself.
    fireEvent.click(screen.getByText(/^Buy/));
    expect(screen.queryByRole('alertdialog')).toBeNull();
  });

  it('a fixed height that fits the rows it covers (measured at 1440, 1024 and 768 wide)', () => {
    // Over the order ticket: Notional (28 px), 6, GTC, 6 above Send: 58 px
    // from the preview's top to 6 px over Send; the shortcuts (25% to Max)
    // and the fields above stay in view.
    const over = ruleOf('.confirm.confirmOver');
    expect(over).toMatch(/\sheight: 58px;/);
    expect(over).toMatch(/flex-direction: column;/);
    expect(over).toMatch(/box-sizing: border-box;/);
    expect(over).toMatch(/bottom: calc\(100% \+ 6px\);/);
    // The column's first child keeps its line height, not a 180 px basis.
    expect(ruleOf('.confirm.confirmOver > :first-child')).toMatch(/flex: none;/);
    // Over the Stop tab's options row (24 px) only: 30 px, 4 px over Place.
    const row = ruleOf('.confirm.confirmOver.confirmRow');
    expect(row).toMatch(/\sheight: 30px;/);
    expect(row).toMatch(/flex-direction: row;/);
    expect(row).toMatch(/bottom: calc\(100% \+ 4px\);/);
  });
});

describe('67a: the line under Send says the value the confirm asks about', () => {
  it('the mark moves while the confirm is open: both say the edge it asked about, the new one once it goes', () => {
    const { ask, mark } = farAsk();
    expect(sendNote().textContent.trim()).toBe(
      'Rejected above 1,059.45, where the price band ends',
    );
    mark('1000.98');
    // The ticket renders again (a new quantity: the confirm stays).
    fireEvent.change(screen.getByLabelText('quantity'), { target: { value: '2' } });
    expect(screen.getByRole('alertdialog')).toBe(ask);
    expect(ask.querySelector('strong')?.textContent).toBe('Beyond the price band (1,059.45).');
    expect(sendNote().textContent.trim()).toBe(
      'Rejected above 1,059.45, where the price band ends',
    );
    expect(sendNote().title).toBe(
      'Rejected above 1,059.45, where the price band ends (1,500.00 against the mark 1,009.00, 48.7% through the market)',
    );
    // Answered: the line follows the market again.
    fireEvent.keyDown(ask, { key: 'Escape' });
    expect(sendNote().textContent.trim()).toBe(
      'Rejected above 1,051.02, where the price band ends',
    );
    // Asked again: the confirm and the line, the same new value.
    fireEvent.click(screen.getByRole('button', { name: SEND }));
    expect(screen.getByRole('alertdialog').querySelector('strong')?.textContent).toBe(
      'Beyond the price band (1,051.02).',
    );
    expect(sendNote().textContent.trim()).toBe(
      'Rejected above 1,051.02, where the price band ends',
    );
  });
});

describe('67b: the Stop tab preview line shows the warning and the amount whole', () => {
  it('across the level: the warning, then the amount; the order in the fields and the title', () => {
    ticket();
    crossedStop();
    const preview = screen.getByRole('group', { name: 'trigger preview' });
    expect(preview.className).toContain(styles.previewAcross);
    const [warning, amount] = [...preview.children] as HTMLElement[];
    expect(warning?.tagName).toBe('STRONG');
    expect(warning?.className).toContain(ui.sell);
    expect(warning?.className).toContain(styles.oneLine);
    expect(warning?.textContent.trim()).toBe('Already across: fires on next trade.');
    expect(amount?.className).toContain(styles.previewAmount);
    expect(amount?.textContent).toBe('≈ 1,008.00 USDC');
    expect(preview.textContent).not.toContain('Market order at');
    expect(preview.getAttribute('title')).toBe(
      `${acrossText('last')}. Market order at last ≥ 900.00 (now 1,008.00); child about 1,008.00 USDC near the last trade 1,008.00.`,
    );
  });

  it('the amount never shrinks; only the warning can be cut, and it is short', () => {
    expect(ruleOf('.previewAmount')).toMatch(/flex: none;/);
    expect(ruleOf('.previewAcross')).toMatch(/display: flex;/);
    expect(ruleOf('.previewAcross > strong')).toMatch(/min-width: 0;/);
    // 196 px or less at 11 px bold: with its icon and "≈ 1,008.00 USDC",
    // under the narrowest ticket's 312 px.
    for (const s of ['last', 'mark', 'index'] as const) {
      expect(acrossShort(s).length).toBeLessThanOrEqual(35);
    }
    expect(acrossShort('mark')).toBe('Already across: fires on next mark');
  });

  it('not across: the side, the order and the amount, as before', () => {
    ticket();
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }));
    fireEvent.change(screen.getByLabelText('trigger price'), { target: { value: '1100' } });
    fireEvent.change(screen.getByLabelText('trigger quantity'), { target: { value: '1' } });
    const preview = screen.getByRole('group', { name: 'trigger preview' });
    expect(preview.className).not.toContain(styles.previewAcross);
    expect(preview.textContent).toMatch(/Market order at last ≥ 1,100\.00 · ≈ 1,100\.00 USDC$/);
  });
});

describe('67c: Enter in the price while the confirm is open gives it the focus', () => {
  it('the order ticket: the focus back in the price, Enter asks again and focuses Edit price', () => {
    const { os } = farAsk();
    const price = screen.getByLabelText<HTMLInputElement>('price');
    price.focus();
    expect(document.activeElement).toBe(price);
    // Enter in a field: the form's implicit submit.
    fireEvent.submit(screen.getByRole('form', { name: 'order ticket' }));
    const ask = screen.getByRole('alertdialog', { name: 'Send the order anyway' });
    expect(document.activeElement).toBe(within(ask).getByRole('button', { name: 'Edit price' }));
    expect(newOrders(os)).toHaveLength(0);
    // Escape still goes back to the price.
    fireEvent.keyDown(ask, { key: 'Escape' });
    expect(document.activeElement).toBe(price);
  });

  it('Enter with no confirm open: Edit price has the focus', () => {
    ticket();
    fireEvent.change(screen.getByLabelText('price'), { target: { value: '1500' } });
    fireEvent.change(screen.getByLabelText('quantity'), { target: { value: '1' } });
    screen.getByLabelText<HTMLInputElement>('price').focus();
    fireEvent.submit(screen.getByRole('form', { name: 'order ticket' }));
    expect(document.activeElement?.textContent).toBe('Edit price');
  });

  it('the Stop tab: Enter in the trigger while its confirm is open focuses Edit trigger', () => {
    ticket();
    crossedStop();
    const form = screen.getByRole('form', { name: 'stop orders' });
    fireEvent.submit(form);
    const level = screen.getByLabelText<HTMLInputElement>('trigger price');
    level.focus();
    fireEvent.submit(form);
    expect(document.activeElement?.textContent).toBe('Edit trigger');
  });
});
