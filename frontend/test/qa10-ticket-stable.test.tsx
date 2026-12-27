// @vitest-environment jsdom
// QA round 10 (live 1.0.4): a ticket whose controls never move with what
// it says (59), a one line chart legend on narrow or short panes and a
// price pane of its own (60), whole account tabs only (61).
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import type { Instrument } from '../src/store/market';
import { publishedFromWire } from '../src/units';
import { MAIN_PANE_MIN_PX, paneHeights, tightLegend } from '../src/ui/chart/CandleChart';
import { StreamSummary } from '../src/ui/Shell';
import { fitTabs } from '../src/ui/tabs';
import { AccountTabs, TicketPanel } from '../src/ui/Trading';
import { definition, FakeNet, FakeTimers, SEND } from './fake';

afterEach(cleanup);

const css = (f: string) => readFileSync(join(process.cwd(), 'src/ui', f), 'utf8');
/** One CSS rule's body, by its exact selector. */
const ruleOf = (src: string, selector: string): string => {
  const at = src.indexOf(`${selector} {`);
  return at < 0 ? '' : src.slice(at, src.indexOf('}', at));
};

const quiet = {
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
const instrument = {
  id: 42,
  symbol: 'XYZ-PERP',
  kind: 'Perpetual',
  tick: publishedFromWire('0.5'),
  lot: publishedFromWire('0.01'),
  contractSize: publishedFromWire('1'),
  minQty: 1n,
  maxQty: 1000n,
  expiry: 0n,
  strike: publishedFromWire('0'),
  putCall: 'None',
  status: 'Active',
} as unknown as Instrument;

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

/** Market and orders clients with the perpetual listed and an order session open. */
function trading() {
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
  ms.emit(quiet);
  ms.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
  os.open();
  os.emit(quiet);
  orders.openSession('on');
  os.emit(sessionInfo);
  return { market, orders, os };
}
const lastReq = (os: { sent: unknown[] }) => (os.sent.at(-1) as { reqId: string }).reqId;

/** The order ticket's own children, as tag and role: what can change its height. */
const shape = (form: HTMLElement) =>
  [...form.children].map((c) => `${c.tagName}:${c.getAttribute('role') ?? ''}`).join(' ');

describe('59: no control of the ticket moves after an action', () => {
  it('one status line, kept empty before any order, says each answer in place', () => {
    const { orders, os } = trading();
    render(<TicketPanel orders={orders} instrument={instrument} />);
    const form = screen.getByRole('form', { name: 'order ticket' });
    const line = screen.getByRole('status');
    expect(line.textContent).toBe('');
    expect(line.className).toMatch(/statusLine/);
    const before = shape(form);
    const send = (price: string) => {
      fireEvent.change(screen.getByLabelText('price'), { target: { value: price } });
      fireEvent.change(screen.getByLabelText('quantity'), { target: { value: '1' } });
      fireEvent.click(screen.getByRole('button', { name: SEND }));
      return lastReq(os);
    };
    // Accepted, then cancelled.
    const first = send('1500');
    expect(screen.getByRole('status')).toBe(line);
    expect(line.textContent).toMatch(/^Sent \(ClOrdId 1, session 3\)/);
    act(() => {
      os.emit(
        report('orderAccepted', 10, {
          reqRef: first,
          reqSession: 3,
          orderId: '20',
          clOrdId: '1',
          limit: '3000',
        }),
      );
    });
    expect(line.textContent).toBe('Accepted (ClOrdId 1, session 3)');
    expect(shape(form)).toBe(before);
    act(() => {
      os.emit(
        report('orderDone', 11, {
          orderId: '20',
          clOrdId: '1',
          terminal: 'cancelled',
          cancelReason: 'requested',
          leaves: '0',
          status: 'cancelled',
        }),
      );
    });
    expect(line.textContent).toMatch(/^Accepted, then cancelled \(ClOrdId 1/);
    // Filled: the same line, no second one under it.
    const second = send('1500.5');
    act(() => {
      os.emit(
        report('orderAccepted', 12, {
          reqRef: second,
          reqSession: 3,
          orderId: '21',
          clOrdId: '2',
          limit: '3001',
        }),
      );
      os.emit(
        report('fill', 13, {
          orderId: '21',
          clOrdId: '2',
          tradeId: '1',
          liquidity: 'taker',
          price: '3001',
          qty: '100',
          cumQty: '100',
          leaves: '0',
          status: 'filled',
        }),
      );
    });
    expect(screen.getByRole('status')).toBe(line);
    expect(line.textContent).toMatch(/^Filled 1\.00 @ 1,500\.50 \(ClOrdId 2/);
    // Rejected.
    const third = send('1499');
    act(() => {
      os.emit(
        report('orderRejected', 14, {
          reqRef: third,
          reqSession: 3,
          orderId: '0',
          clOrdId: '3',
          reason: 'BookRefused',
          subCode: 4,
          text: 'InsufficientLiquidity',
          status: 'rejected',
          leaves: '0',
        }),
      );
    });
    expect(screen.getByRole('status')).toBe(line);
    expect(line.textContent).toMatch(/^Rejected: .*\(ClOrdId 3, session 3\)$/);
    // The earlier orders are in the line's title, not in a list that grows the ticket.
    expect(screen.queryByLabelText('earlier orders from this ticket')).toBeNull();
    expect(line.getAttribute('title')).toMatch(
      /^Rejected: [^\n]*\(ClOrdId 3[^\n]*\nEarlier: Filled 1\.00 @ 1,500\.50 \(ClOrdId 2[^\n]*\nEarlier: Accepted, then cancelled \(ClOrdId 1/,
    );
    expect(shape(form)).toBe(before);
  });

  it('a refusal and a Close note take the same line', () => {
    const { orders } = trading();
    render(<TicketPanel orders={orders} instrument={instrument} />);
    const line = screen.getByRole('status');
    fireEvent.change(screen.getByLabelText('price'), { target: { value: '1500' } });
    fireEvent.change(screen.getByLabelText('quantity'), { target: { value: '1' } });
    // Enter in a field with the session gone: the ticket refuses, on the line.
    act(() => {
      orders.closeSession();
    });
    fireEvent.submit(screen.getByRole('form', { name: 'order ticket' }));
    expect(screen.getAllByRole('status')).toEqual([line]);
    expect(line.textContent).toMatch(/^Not sent: no open session/);
  });

  it('the answer has a room of fixed height, two lines or three (QA N132); the Stop preview one', () => {
    const t = css('Trading.module.css');
    const line = ruleOf(t, '.statusLine');
    expect(line).toMatch(/height: calc\(var\(--lines\) \* 16px\);/);
    expect(line).toMatch(/flex: none;/);
    const text = ruleOf(t, '.statusText');
    expect(text).toMatch(/-webkit-line-clamp: var\(--lines\);/);
    expect(t).toMatch(/@media \(width < 1360px\) \{\s*\.statusLine \{\s*--lines: 3;/);
    expect(ruleOf(t, '.previewLine')).toMatch(/height: 14px;/);
    expect(t).not.toMatch(/\.earlier \{/);
  });

  it('the Stop tab keeps one line for its answer or its problem, in place', () => {
    const { orders, os } = trading();
    render(<TicketPanel orders={orders} instrument={instrument} />);
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }));
    const stop = screen.getByRole('form', { name: 'stop orders' });
    const line = stop.querySelector('[role="status"]');
    expect(line?.textContent).toBe('');
    expect(line?.className).toMatch(/statusLine/);
    // No trigger: what is missing, on the preview's own line (QA N104).
    fireEvent.submit(stop);
    const missing = screen.getByText('Enter a trigger and a quantity');
    expect(missing.className).toMatch(/previewLine/);
    expect(missing.getAttribute('title')).toBe(missing.textContent);
    expect(line?.textContent).toBe('');
    fireEvent.change(screen.getByLabelText('trigger price'), { target: { value: '900' } });
    fireEvent.change(screen.getByLabelText('trigger quantity'), { target: { value: '1' } });
    fireEvent.submit(stop);
    expect(os.sent.at(-1)).toMatchObject({ type: 'placeTrigger' });
    const sent = stop.querySelector('[role="status"]');
    expect(sent?.className).toMatch(/statusLine/);
    expect(sent?.textContent).toBe('Sent');
  });
});

describe('60: the legend and the price pane on a short or narrow chart', () => {
  it('the price pane keeps 240 px while the oscillators give way (165 px at 768 x 757)', () => {
    expect(MAIN_PANE_MIN_PX).toBe(240);
    // The 768 x 757 chart: 413 px of canvas with RSI and MACD.
    expect(paneHeights(413, 2)[0]).toBe(240);
  });

  it('one line on a narrow chart or a short price pane, the whole legend otherwise', () => {
    // 768 x 757: about 380 px wide.
    expect(tightLegend(380, 413, 2)).toBe(true);
    // Wide, with a price pane of 240 px or more.
    expect(tightLegend(900, 413, 2)).toBe(false);
    expect(tightLegend(900, 588, 2)).toBe(false);
    // Wide but short: the oscillators at their floor leave the price pane under 240.
    expect(tightLegend(900, 300, 2)).toBe(true);
    // Not laid out: no decision.
    expect(tightLegend(0, 0, 2)).toBe(false);
  });

  it('collapsed, only the OHLC line shows; a hover or the toggle shows the rest', () => {
    const c = css('chart/CandleChart.module.css');
    expect(
      ruleOf(c, ".readout[data-collapsed='true']:not(:hover, :focus-within) > :not(.legendHead)"),
    ).toMatch(/display: none;/);
    expect(ruleOf(c, ".readout[data-collapsed='true'] .legendHead")).toMatch(/flex-wrap: nowrap;/);
    expect(ruleOf(c, '.legendToggle')).toMatch(/pointer-events: auto;/);
    // Over the chart's canvases, so its toggle and hover can be reached.
    expect(ruleOf(c, '.readout')).toMatch(/z-index: 3;/);
  });
});

describe('61: the account tab row shows whole tabs only', () => {
  it('the tabs that do not fit are in the "+N" menu, never a sliver', () => {
    expect(fitTabs([90, 110, 60, 130, 130], 300, 0)).toEqual([true, true, false, false, false]);
    // jsdom lays nothing out: every tab is in the row, and no "+N".
    const { orders, market } = trading();
    render(<AccountTabs orders={orders} market={market.store} selected={42} />);
    expect(screen.getAllByRole('tab')).toHaveLength(6);
    expect(screen.queryByRole('button', { name: /more tabs/ })).toBeNull();
    expect(document.querySelector('[data-cut]')).toBeNull();
  });
});

describe('62: the header keeps its stats whatever the order session', () => {
  it('in the compact layout the streams are one count, as wide with a session as without', () => {
    const app = css('App.module.css');
    const compact = app
      .split('@media (max-width: 1563px) {')
      .slice(1)
      .map((b) => b.split('\n}')[0] ?? '')
      .join('\n');
    // The words ("orders no session" against "orders live") made the
    // header's width depend on the session: the stats gave way to them.
    expect(compact).toMatch(/\.stream > \[aria-hidden='true'\] \{\s*display: none/);
    expect(compact).toMatch(/\.streamSummary \{\s*display: inline-flex/);
    expect(compact).toMatch(/\.clock \[data-part='date'\] \{\s*display: none/);
  });

  it('the count reads "1/2" with no session and "2/2" with one: the same width', () => {
    const { rerender } = render(
      <StreamSummary
        streams={[
          ['market', 'open'],
          ['orders', 'idle'],
        ]}
      />,
    );
    const count = () => document.querySelector('[title^="market"]')?.textContent;
    expect(count()).toBe('1/2');
    rerender(
      <StreamSummary
        streams={[
          ['market', 'open'],
          ['orders', 'open'],
        ]}
      />,
    );
    expect(count()).toBe('2/2');
  });
});
