// @vitest-environment jsdom
// QA item 88 (found by our own agent, predates 1.0.14): at 1440 x 757 an
// option ticket with its IM · Fee rows open was taller than the ticket's
// row, so the column scrolled and the sticky send bar sat over the last
// rows (Collateral after, Max size), and Send moved (614 closed, 670 open).
// The fields now scroll in a box of their own over the send bar, which
// stays at one place under them; the Stop tab's fields do the same over
// Place, which sits where Send does. Measured in a browser at 1440 x 757,
// 1280 x 757, 1024 x 757 and 768 x 857 (every kind, type and state): no
// row under the button, every row reachable, one button y per window.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import type { Instrument } from '../src/store/market';
import { moreEdges, ScrollBody } from '../src/ui/ScrollBody';
import { TicketPanel } from '../src/ui/Trading';
import { definition, FakeNet, FakeTimers, released } from './fake';

afterEach(cleanup);

const css = (f: string) => readFileSync(join(process.cwd(), 'src/ui', f), 'utf8');
/** One CSS rule's body, by its exact selector (the first one). */
const ruleOf = (src: string, selector: string): string => {
  const at = src.indexOf(`${selector} {`);
  return at < 0 ? '' : src.slice(at, src.indexOf('}', at));
};
/** The compact layout's media blocks (up to 1563 px), one after the other. */
const compact = (src: string): string =>
  src
    .split('@media (max-width: 1563px) {')
    .slice(1)
    .map((b) => b.split(/\n}\n/)[0] ?? '')
    .join('\n');

const E = '1806048000000000000';
const welcome = {
  type: 'welcome',
  protocol: 1,
  feed: 1,
  heartbeatMs: 0,
  account: 7,
  runId: 'r',
  cashDecimals: 6,
  xyzQuantum: '0.001',
  economics: {
    fees: {
      linear: { basis: 'notional', makerBps: '-1', takerBps: '5' },
      option: { basis: 'underlyingCapped', cap: '0.125', makerBps: '3', takerBps: '3' },
    },
    margin: {
      imRate: '0.10',
      mmRate: '0.05',
      optFloor: '0.10',
      optIm: '0.15',
      rule: 'xynthex-m2/1',
    },
  },
};

/** A call's ticket (strike 100, contract 0.1), an order session open, its IM · Fee rows open. */
function optionTicket() {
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
  ms.emit(
    definition(100, 'XYZ-20270105-100-C', 'Option', 1, {
      tick: '0.01',
      lot: '1',
      contractSize: '0.1',
      expiry: E,
      strike: '100',
      putCall: 'Call',
    }),
  );
  market.watchInstrument(100);
  ms.emit({
    type: 'mark',
    ...released(2),
    instrument: 100,
    instSeq: '1',
    eventT: '1',
    value: '5',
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
  os.emit({
    type: 'collateral',
    seq: '2',
    t: E,
    cash: '2000000000',
    xyz: '0',
    equity: '2000000000',
    collateral: '2000000000',
    im: '0',
    mm: '0',
  });
  render(
    <TicketPanel
      orders={orders}
      instrument={market.store.instrument(100) as Instrument}
      market={market.store}
    />,
  );
  fireEvent.click(screen.getByText('IM · Fee'));
  const form = screen.getByRole('form', { name: 'order ticket' });
  return { form };
}

/** `b` comes after `a` in the document (and is not inside it). */
const after = (a: Node, b: Node) =>
  (a.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING) !== 0 && !a.contains(b);

describe('88: the edges of a scroll box with more past them', () => {
  it('names above, below, both or none; half a pixel of rounding is not more', () => {
    expect(moreEdges(0, 100, 100)).toBe('');
    expect(moreEdges(0, 100, 150)).toBe('below');
    expect(moreEdges(50, 100, 150)).toBe('above');
    expect(moreEdges(20, 100, 150)).toBe('above below');
    expect(moreEdges(0.4, 100, 100.3)).toBe('');
  });

  it('marks them on the box as it scrolls and as its content changes', async () => {
    const { container, rerender } = render(
      <ScrollBody className="b">
        <p>one</p>
      </ScrollBody>,
    );
    const box = container.firstElementChild as HTMLElement;
    let scrollHeight = 150;
    Object.defineProperty(box, 'clientHeight', { configurable: true, get: () => 100 });
    Object.defineProperty(box, 'scrollHeight', { configurable: true, get: () => scrollHeight });
    const at = (top: number) => {
      box.scrollTop = top;
      fireEvent.scroll(box);
      return box.getAttribute('data-more');
    };
    expect(at(0)).toBe('below');
    expect(at(20)).toBe('above below');
    expect(at(50)).toBe('above');
    // The content shrinks to fit (a row closed): no fade left.
    box.scrollTop = 0;
    scrollHeight = 100;
    rerender(
      <ScrollBody className="b">
        <p>one</p>
        <p>two</p>
      </ScrollBody>,
    );
    await act(async () => {
      await Promise.resolve();
    });
    expect(box.hasAttribute('data-more')).toBe(false);
  });
});

describe('88: the ticket keeps its rows over the send bar, never under it', () => {
  it("has the IM · Fee rows and the options in the fields' scroll box, Send under it", () => {
    const { form } = optionTicket();
    const body = form.querySelector<HTMLElement>('[class*="ticketBody"]');
    expect(body).not.toBeNull();
    if (body === null) return;
    // Everything typed or read before sending is in the box.
    for (const el of [
      screen.getByRole('group', { name: 'side' }),
      screen.getByRole('group', { name: 'type' }),
      screen.getByLabelText('price'),
      screen.getByLabelText('quantity'),
      screen.getByRole('group', { name: 'pre-trade preview' }),
      screen.getByText('Collateral after'),
      screen.getByText('Max size'),
      screen.getByRole('button', { name: /^More options/ }),
    ]) {
      expect(body.contains(el)).toBe(true);
    }
    // Send, the line under it, Available and the status line come after it.
    const send = form.querySelector<HTMLButtonElement>('button[type="submit"]');
    expect(send).not.toBeNull();
    if (send === null) return;
    const bar = send.closest('[class*="sendBar"]');
    expect(bar).not.toBeNull();
    if (bar === null) return;
    expect(after(body, bar)).toBe(true);
    const avail = [...form.querySelectorAll('span')].find((s) =>
      s.textContent.startsWith('Available'),
    );
    expect(avail).toBeDefined();
    if (avail !== undefined) expect(after(body, avail)).toBe(true);
    expect(after(body, screen.getByRole('status'))).toBe(true);
  });

  it("has the Stop tab's fields in their own scroll box, Place and Available under it", () => {
    const { form } = optionTicket();
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }));
    const stop = screen.getByRole('form', { name: 'stop orders' });
    expect(stop.className).toMatch(/stopForm/);
    const body = stop.querySelector<HTMLElement>('[class*="stopBody"]');
    expect(body).not.toBeNull();
    if (body === null) return;
    for (const label of ['trigger type', 'trigger source', 'trigger price', 'trigger quantity']) {
      expect(body.contains(screen.getByLabelText(label))).toBe(true);
    }
    expect(
      body.contains(screen.getAllByRole('button', { name: /^More options/ }).at(-1) ?? null),
    ).toBe(true);
    const place = screen.getByRole('button', { name: /^Place / });
    expect(after(body, place)).toBe(true);
    const avail = [...stop.querySelectorAll('span')].find((s) =>
      s.textContent.startsWith('Available'),
    );
    expect(avail).toBeDefined();
    if (avail !== undefined) expect(after(body, avail)).toBe(true);
    // The side and type rows stay in the order ticket's own box, above.
    expect(
      form
        .querySelector('[class*="ticketBody"]')
        ?.contains(screen.getByRole('group', { name: 'type' })),
    ).toBe(true);
  });

  it('in the compact layout gives way in the fields only, with a fade where there is more', () => {
    const app = compact(css('App.module.css'));
    expect(ruleOf(app, '  .ticketColumn > :global(#order-ticket)')).toMatch(/min-height: 0;/);
    const t = compact(css('Trading.module.css'));
    expect(ruleOf(t, '  :global(#order-ticket) > .ticket')).toMatch(/min-height: 0;/);
    const box = ruleOf(
      t,
      '  :global(#order-ticket) .ticketBody,\n  :global(#order-ticket) .stopBody',
    );
    expect(box).toMatch(/overflow-y: auto;/);
    expect(box).toMatch(/min-height: 0;/);
    expect(box).toMatch(/flex: 0 1 auto;/);
    // Send, Place, Available and the status lines never shrink.
    expect(
      ruleOf(
        t,
        '  :global(#order-ticket) .stopForm > .stopShort > :not(.stopBody),\n  :global(#order-ticket) > .ticket > .ticketFields > :not(.ticketBody),\n  :global(#order-ticket) > .ticket > :not(.ticketFields)',
      ),
    ).toMatch(/flex: none;/);
    // Place at Send's height: the bar keeps room for Send's note line.
    expect(
      ruleOf(t, "  :global(#order-ticket) .stopForm > .stopShort > [class*='stickySubmit']"),
    ).toMatch(/padding-bottom: calc\(var\(--space-4\) \+ 14px\);/);
    for (const more of ['below', 'above', 'above below']) {
      expect(
        ruleOf(t, `  .ticketBody[data-more='${more}'],\n  .stopBody[data-more='${more}']`),
      ).toMatch(/mask-image: linear-gradient\(/);
    }
  });

  it('dims the fields in the box when entry is closed, as it did when they were the form’s', () => {
    const t = css('Trading.module.css');
    expect(t).toMatch(
      /\.ticketFields:disabled\s+> :not\(\.ticketBody, [^)]*\),\n\.ticketFields:disabled > \.ticketBody > :not\(\[role='alert'\], \[role='status'\]\) \{\n {2}opacity: 0\.55;/,
    );
  });
});
