// @vitest-environment jsdom
// QA 54 to 56 (round 9): one run change notice instead of three banners,
// past runs' verification as a mark on the run pill, chain charts that
// size to their panels, and order tags clear of the chart's legend.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import type { StatusRead } from '../src/client/status';
import type { Instrument } from '../src/store/market';
import { publishedFromWire } from '../src/units';
import { orderTagSpot, stackTags, tagFloor } from '../src/ui/chart/CandleChart';
import { RunVerificationMark, verificationNote } from '../src/ui/PreviousRun';
import { RunStatePill } from '../src/ui/RunPill';
import { ReconnectBanner, RunChangeNotice } from '../src/ui/RunStates';
import { TokenGate } from '../src/ui/TokenGate';
import { TicketPanel } from '../src/ui/Trading';
import { FakeNet, FakeTimers } from './fake';

afterEach(cleanup);

const css = (f: string) => readFileSync(join(process.cwd(), 'src/ui', f), 'utf8');
/** One CSS rule's body, by its exact selector. */
const ruleOf = (src: string, selector: string): string => {
  const at = src.indexOf(`${selector} {`);
  return at < 0 ? '' : src.slice(at, src.indexOf('}', at));
};

const welcome = (runId: string) => ({
  type: 'welcome',
  protocol: 1,
  feed: 1,
  heartbeatMs: 0,
  account: 7,
  runId,
  cashDecimals: 6,
  xyzQuantum: '0.001',
});
const sessionInfo = {
  type: 'sessionInfo',
  session: 3,
  account: 7,
  cod: 'on',
  cashDecimals: 6,
  xyzQuantum: '0.001',
};
const E = '1806048000000000000';
const snapshot = (positions: number, orders: number) => ({
  type: 'accountSnapshot',
  id: 1,
  seq: '50',
  t: E,
  orders: Array.from({ length: orders }, (_, n) => ({
    orderId: String(7 + n),
    clOrdId: String(1 + n),
    session: 3,
    instrument: 42,
    side: 'buy',
    price: '1',
    leaves: '1',
    cumQty: '0',
    status: 'new',
  })),
  positions: Array.from({ length: positions }, (_, n) => ({ instrument: 42 + n, lots: '3' })),
  collateral: null,
  liquidation: null,
});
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

/** Clients in run aaaa·1111 with an open session, holding what `held` says; then run bbbb·2222 starts. */
function runChanged(held: { positions: number; orders: number } | null) {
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
  ms.emit(welcome('aaaa1111-0000'));
  os.open();
  os.emit(welcome('aaaa1111-0000'));
  if (held !== null) os.emit(snapshot(held.positions, held.orders));
  orders.openSession('on');
  os.emit(sessionInfo);
  render(
    <>
      <ReconnectBanner market={market} orders={orders} />
      <RunChangeNotice orders={orders} />
      <TicketPanel orders={orders} instrument={instrument} />
    </>,
  );
  act(() => {
    orders.newRun('bbbb2222-0000');
    timers.advance(0);
  });
  const next = net.last();
  act(() => {
    next.open();
    next.emit(welcome('bbbb2222-0000'));
  });
  return { orders, next };
}

const reopenButtons = () => screen.queryAllByRole('button', { name: 'Reopen order session' });
const notice = () => screen.queryByRole('status', { name: 'run changed' });

describe('QA 54: one run change notice', () => {
  it('says what carried on and what was cancelled in one notice, with one Reopen on the screen and Dismiss', () => {
    const { orders, next } = runChanged({ positions: 1, orders: 1 });
    const n = notice();
    expect(n?.textContent).toContain(
      'Run aaaa·1111 ended: your 1 order was cancelled; your balances and 1 position carry on into run bbbb·2222',
    );
    // No second banner saying the same.
    expect(document.body.textContent).not.toContain('A new run started');
    // (The ticket's status line is kept when empty, QA 59: it says nothing here.)
    expect(screen.getAllByRole('status').filter((s) => s.textContent !== '')).toHaveLength(1);
    // One Reopen: the notice's; the ticket points to it.
    expect(reopenButtons()).toHaveLength(1);
    expect(n?.contains(reopenButtons()[0] as HTMLElement)).toBe(true);
    expect(document.body.textContent).toContain('Reopen the order session from the notice above');
    fireEvent.click(reopenButtons()[0] as HTMLElement);
    expect(next.sent.at(-1)).toMatchObject({ type: 'openSession', cod: 'on' });
    act(() => {
      next.emit(sessionInfo);
    });
    // The session is open: no Reopen anywhere, the notice stays until dismissed.
    expect(reopenButtons()).toHaveLength(0);
    expect(notice()).not.toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Dismiss' }));
    expect(notice()).toBeNull();
    expect(orders.runChange()).toBeNull();
  });

  it('a singular count reads "was"; positions alone are only carried', () => {
    runChanged({ positions: 0, orders: 1 });
    expect(notice()?.textContent).toContain(
      'ended: your 1 order was cancelled; your balances carry on into run',
    );
  });

  it('positions alone: nothing was cancelled', () => {
    runChanged({ positions: 2, orders: 0 });
    expect(notice()?.textContent).toContain(
      'ended: your balances and 2 positions carry on into run bbbb·2222',
    );
    expect(notice()?.textContent).not.toMatch(/cancelled/);
  });

  it('nothing held: "New run started" (balances and positions carry on) with Reopen and no Dismiss; gone once the session is open', () => {
    const { next } = runChanged({ positions: 0, orders: 0 });
    expect(notice()?.textContent).toBe(
      'New run started: your balances and positions carry on; open orders end with each runReopen order session',
    );
    expect(screen.queryByRole('button', { name: 'Dismiss' })).toBeNull();
    expect(reopenButtons()).toHaveLength(1);
    fireEvent.click(reopenButtons()[0] as HTMLElement);
    act(() => {
      next.emit(sessionInfo);
    });
    expect(notice()).toBeNull();
  });

  it('a reopen in flight reads "Reopening…" and is disabled', () => {
    runChanged({ positions: 2, orders: 3 });
    fireEvent.click(reopenButtons()[0] as HTMLElement);
    const b = screen.getByRole('button', { name: 'Reopening…' });
    expect((b as HTMLButtonElement).disabled).toBe(true);
    expect(notice()?.textContent).toContain(
      'your 3 orders were cancelled; your balances and 2 positions carry on',
    );
  });

  it('is one row of 40 px, accent tinted, its text two lines at most', () => {
    const rule = ruleOf(css('RunStates.module.css'), '.runChange');
    expect(rule).toMatch(/min-height: 40px;/);
    expect(rule).toMatch(/padding: 6px 16px;/);
    expect(rule).toMatch(/background: var\(--accent-subtle\);/);
    expect(rule).toMatch(/border-bottom: 1px solid var\(--border-subtle\);/);
    expect(ruleOf(css('RunStates.module.css'), '.runChangeText')).toMatch(/-webkit-line-clamp: 2;/);
  });
});

describe('QA 55: past runs that could not be verified', () => {
  const RUN = '0227d3ea-0000-0000-0000-000000000000';

  it('a cut run is a mark on the pill, worded for users, with nothing to do', () => {
    const note = verificationNote(
      { runId: RUN, verification: 'unverifiable', reason: 'build' },
      0,
      1,
    );
    expect(note).toEqual({
      title: 'Run 0227·d3ea could not be verified',
      tone: 'sealing',
      runs: [{ id: '0227·d3ea', why: 'it was recorded by another build' }],
      closing:
        'Its results are provisional, not final. Nothing for you to do: this run trades normally.',
    });
    expect(verificationNote(undefined, 0, 2)?.closing).toMatch(/^Their results/);
    // A failed verification: the same mark in the error colour.
    const failed = verificationNote({ runId: RUN, verification: 'mismatch' }, 1, 3);
    expect(failed?.tone).toBe('error');
    expect(failed?.title).toBe(
      'Run 0227·d3ea failed verification; 3 earlier runs could not be verified',
    );
  });

  it('the mark opens its popover on hover, focus or click; Escape closes it', () => {
    const note = verificationNote(undefined, 0, 1);
    if (note === null) throw new Error('no note');
    render(
      <RunStatePill phase="live" runId="7f3a0142" mark={<RunVerificationMark note={note} />} />,
    );
    const mark = screen.getByRole('button', { name: '1 earlier run could not be verified' });
    // Outside the pill's live region: opening the popover announces nothing there.
    expect(screen.getByRole('status', { name: 'run live' }).contains(mark)).toBe(false);
    expect(screen.queryByRole('tooltip')).toBeNull();
    fireEvent.mouseEnter(mark.parentElement as HTMLElement);
    expect(screen.getByRole('tooltip').textContent).toContain('Nothing for you to do');
    fireEvent.keyDown(document, { key: 'Escape' });
    expect(screen.queryByRole('tooltip')).toBeNull();
    fireEvent.mouseLeave(mark.parentElement as HTMLElement);
    fireEvent.focus(mark);
    expect(screen.getByRole('tooltip')).toBeTruthy();
    fireEvent.blur(mark);
    expect(screen.queryByRole('tooltip')).toBeNull();
    // A click pins it: the pointer leaving does not close it; a second click does.
    fireEvent.click(mark);
    fireEvent.mouseLeave(mark.parentElement as HTMLElement);
    expect(screen.getByRole('tooltip')).toBeTruthy();
    expect(mark.getAttribute('aria-expanded')).toBe('true');
    fireEvent.click(mark);
    expect(screen.queryByRole('tooltip')).toBeNull();
  });

  it('the login card has the mark on its pill and no banner', async () => {
    const read: () => Promise<StatusRead> = () =>
      Promise.resolve({
        kind: 'ok',
        status: {
          phase: 'live',
          runId: '7f3a0142',
          sealed: false,
          previous: { runId: RUN, verification: 'unverifiable', reason: 'build' },
          verifyUnverifiable: 2,
        },
      });
    render(<TokenGate onToken={() => undefined} error={null} readPublicStatus={read} />);
    expect(await screen.findByRole('status', { name: 'run live' })).toBeTruthy();
    expect(
      screen.getByRole('button', {
        name: 'Run 0227·d3ea could not be verified; 1 earlier run could not be verified',
      }),
    ).toBeTruthy();
    expect(document.body.textContent).not.toMatch(/could not be verified|results are not final/);
  });

  it('the app and the login render no verification banner any more', () => {
    for (const f of ['App.tsx', 'TokenGate.tsx']) {
      expect(css(f)).not.toMatch(/VerifyMismatchBanner/);
    }
  });

  it('every chain chart fills its box and follows its size, none at a fixed height', () => {
    const src = css('OptionsChain.tsx');
    const charts = src.match(/<XYChart[\s\S]*?\/>/g) ?? [];
    // The smile, the skew, the greeks and the term structure.
    expect(charts.length).toBeGreaterThanOrEqual(4);
    for (const c of charts.filter((c) => !c.includes('CompactChain'))) {
      expect(c).toMatch(/height="fill"/);
    }
    expect(src).not.toMatch(/height=\{\d+\}/);
    // XYChart resizes the plot with its host.
    expect(readFileSync(join(process.cwd(), 'src/ui/chart/XYChart.tsx'), 'utf8')).toMatch(
      /new ResizeObserver/,
    );
    const lower = ruleOf(css('OptionsChain.module.css'), '.lower');
    expect(lower).toMatch(/min-height: 150px;/);
  });
});

describe('QA 56: order tags clear of the legend, the legend on a panel', () => {
  it('an order above the range stands under the legend, not over it', () => {
    expect(orderTagSpot(-400, 300, 50)).toEqual({ y: 62, edge: 'above' });
    expect(orderTagSpot(-400, 300)).toEqual({ y: 12, edge: 'above' });
    // On its line when in range.
    expect(orderTagSpot(120, 300, 50)).toEqual({ y: 120, edge: null });
  });

  it('the stack starts under the floor and keeps the tags apart', () => {
    expect(stackTags([12, 40], 300, 20, 50)).toEqual([62, 82]);
    // No floor: as before.
    expect(stackTags([12, 12], 300)).toEqual([12, 32]);
    expect(stackTags([100], 300, 20, 50)).toEqual([100]);
  });

  it('the floor is the legend bottom only when the legend reaches the tags column', () => {
    // A 560 px chart, a 70 px axis: the legend's lines run to 500 px.
    expect(tagFloor({ bottom: 60, right: 500 }, 560, 70)).toBe(62);
    // A wide chart: the legend ends far left of the tags.
    expect(tagFloor({ bottom: 60, right: 500 }, 1200, 70)).toBe(0);
    expect(tagFloor(null, 560, 70)).toBe(0);
  });

  it('the legend has a translucent panel; the position row reads primary', () => {
    const c = css('chart/CandleChart.module.css');
    const rule = ruleOf(c, '.readout');
    expect(rule).toMatch(/background: color-mix\(in srgb, var\(--bg-panel\) 85%, transparent\);/);
    expect(rule).toMatch(/padding: 4px 6px;/);
    expect(rule).toMatch(/border-radius: var\(--radius-xs\);/);
    expect(ruleOf(c, '.position')).toMatch(/color: var\(--text-primary\);/);
  });
});
