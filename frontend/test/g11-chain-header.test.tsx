// @vitest-environment jsdom
// G11: the option chain's header cut "Settlement" at 1280 px and under, and
// "Time to expiry" at 768 px, with no way to read them. What does not fit is
// now behind the "+n" button, as in the instrument's header.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import { TopBar } from '../src/ui/Shell';
import { definition, FakeNet, FakeTimers } from './fake';

const MS = 1_000_000n;
const EXPIRY = BigInt(Date.UTC(2027, 0, 8, 8, 0)) * MS;

// Widths as laid out (12 px type), in px.
const width = (el: HTMLElement): number => {
  const label = el.dataset.stat;
  if (label !== undefined) return label === 'Settlement' ? 216 : 80;
  if (el.className.includes('gapProbe')) return 12;
  if (el.tagName === 'BUTTON') return 29;
  return el.dataset.expiryForm === undefined ? 0 : room;
};
let room = 0;
let column = false;

beforeEach(() => {
  column = false;
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (
    this: HTMLElement,
  ) {
    return { width: width(this) } as DOMRect;
  });
  const real = window.getComputedStyle.bind(window);
  vi.spyOn(window, 'getComputedStyle').mockImplementation((el, pseudo) =>
    column && (el as HTMLElement).dataset.expiryForm !== undefined
      ? ({ flexDirection: 'column' } as CSSStyleDeclaration)
      : real(el, pseudo),
  );
});
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

function chain(at: number) {
  room = at;
  const net = new FakeNet();
  const options = { url: 'u', token: 't', socket: net.factory, timers: new FakeTimers() };
  const market = new MarketClient(options);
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
  ms.emit(
    definition(100, 'XYZ-20270108-1000-C', 'Option', 1, {
      tick: '0.05',
      lot: '1',
      contractSize: '0.1',
      expiry: String(EXPIRY),
      strike: '1000',
      putCall: 'Call',
      settlementWindow: String(1_800_000n * MS),
    }),
  );
  act(() => {
    render(
      <TopBar
        market={market}
        orders={orders}
        selected={null}
        onSelect={() => undefined}
        phase="live"
        screen="chain"
        chainExpiry={EXPIRY}
      />,
    );
  });
}

const names = (root: ParentNode) =>
  [...root.querySelectorAll<HTMLElement>('[data-stat]')]
    .filter((e) => !e.className.includes('dropped'))
    .map((e) => e.dataset.stat?.replace(/ 08 Jan$/, ''));
const bar = () => names(document.querySelector('header') as HTMLElement);

describe("G11: the option chain's header", () => {
  it('shows every stat, and no button, where they fit', () => {
    chain(600);
    expect(bar()).toEqual(['Index', 'Forward', 'ATM IV', 'Time to expiry', 'Settlement']);
    expect(screen.queryByRole('dialog')).toBeNull();
    const more = document.querySelector('header [data-expiry-form] button');
    expect(more?.className).toContain('dropped');
  });

  it.each([
    [420, ['Index', 'Forward', 'ATM IV', 'Time to expiry'], ['Settlement']],
    [310, ['Index', 'Forward', 'ATM IV'], ['Time to expiry', 'Settlement']],
  ])('at %i px the rest is behind "+n"', (at, inBar, hidden) => {
    chain(at);
    expect(bar()).toEqual(inBar);
    const more = screen.getByRole('button', {
      name: `${String(hidden.length)} more: ${hidden.join(', ')}`,
    });
    more.focus();
    fireEvent.click(more);
    const panel = screen.getByRole('dialog', { name: 'more chain stats' });
    expect(names(panel)).toEqual(hidden);
    expect(panel.textContent).toContain('Cash · index TWAP, last 30 min');
    fireEvent.keyDown(document, { key: 'Escape' });
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(document.activeElement).toBe(more);
  });

  it('stacked on a phone: the index and the forward, whatever the width', () => {
    column = true;
    chain(150);
    expect(bar()).toEqual(['Index', 'Forward']);
    fireEvent.click(screen.getByRole('button', { name: /^3 more: ATM IV/ }));
    expect(names(screen.getByRole('dialog', { name: 'more chain stats' }))).toEqual([
      'ATM IV',
      'Time to expiry',
      'Settlement',
    ]);
  });

  it('the phone styles stack the line and keep its button', () => {
    const css = readFileSync(join(__dirname, '../src/ui/App.module.css'), 'utf8');
    const rule = (sel: string) => css.split(`\n  ${sel} {`)[1]?.split('\n  }')[0] ?? '';
    expect(rule('.chainQuote > .ticker')).toMatch(/display: flex;[\s\S]*flex-direction: column;/);
    expect(rule('.chainQuote > .ticker > .more')).toMatch(/height: 24px;/);
    expect(css).not.toContain('.chainTicker');
  });
});
