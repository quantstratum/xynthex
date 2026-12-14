// @vitest-environment jsdom
// QA round 17 on v1.0.9, item 75. a) The ATM strike cell was described by
// the forward label, whose text is "F" and the forward only: the node it
// names now has the whole detail as its text (forward, index, the strikes
// around the line). b) The label's text was an inline box of the font's
// 12 px in the 8 px chip, so measured with getBoundingClientRect it stood
// 0.5 px from the ATM pill (the chip 2.5 px): its box is now the chip's.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import { CompactChain, OptionsChain } from '../src/ui/OptionsChain';
import { definition, FakeNet, FakeTimers, released } from './fake';

afterEach(() => {
  cleanup();
});
beforeEach(() => {
  localStorage.clear();
});

const css = (f: string) => readFileSync(join(__dirname, '../src/ui', f), 'utf8');
const rule = (s: string, selector: string) =>
  new RegExp(`(?:^|\\n)${selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')} \\{([^}]*)\\}`).exec(
    s,
  )?.[1] ?? '';

// 2027-01-05, 00:00 UTC.
const JAN05 = '1799107200000000000';
const STRIKES = Array.from({ length: 13 }, (_, n) => 920 + 10 * n);

/** The QA's chain: strikes 920 to 1,040 (ATM 980), the forward given, index 975.53. */
function setup(forward: string) {
  let feed = 1;
  const rel = () => released((feed += 1));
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
  market.watch('all');
  const sub = (ms.sent as { type: string; id: number }[]).find((m) => m.type === 'subscribe');
  ms.emit({ type: 'definitionsEnd', id: sub?.id ?? 0, defSeq: '0' });
  market.watch('reference');
  STRIKES.forEach((k, n) => {
    for (const [id, pc] of [
      [100 + 2 * n, 'Call'],
      [101 + 2 * n, 'Put'],
    ] as const)
      ms.emit(
        definition(id, `XYZ-20270105-${String(k)}-${pc[0]}`, 'Option', id, {
          expiry: JAN05,
          strike: String(k),
          putCall: pc,
        }),
      );
  });
  ms.emit({
    type: 'refSnapshot',
    ...rel(),
    refSeq: '1',
    index: { eventT: '1', value: '975.53', stale: false },
    forwards: [{ expiry: JAN05, eventT: '1', value: forward }],
    fixings: [],
  });
  return { market, orders };
}

const VIEWS = [
  [
    'the Chain view',
    (c: ReturnType<typeof setup>) => (
      <OptionsChain
        market={c.market}
        orders={c.orders}
        selected={null}
        onSelect={() => {}}
        onTrade={() => {}}
        ticket={null}
        picked={null}
        onPick={() => {}}
      />
    ),
  ],
  [
    'the chain strip on Trade',
    (c: ReturnType<typeof setup>) => (
      <CompactChain
        market={c.market}
        orders={c.orders}
        expiry={BigInt(JAN05)}
        selected={null}
        onSelect={() => {}}
        onTrade={() => {}}
      />
    ),
  ],
] as const;

const atmCell = () =>
  document.querySelector<HTMLElement>('tr[data-atm="true"] > td[data-sticky="both"]');

describe('75a: the ATM strike cell is described by the whole detail, index included', () => {
  for (const [name, view] of VIEWS) {
    for (const [forward, detail] of [
      ['975.60', 'forward 975.60, index 975.53, between strikes 970 and 980'],
      ['982.40', 'forward 982.40, index 975.53, between strikes 980 and 990'],
    ] as const) {
      it(`${name}, F ${forward}: "${detail}"`, () => {
        render(view(setup(forward)));
        const atm = atmCell();
        const ids = (atm?.getAttribute('aria-describedby') ?? '').split(' ');
        expect(ids).toHaveLength(1);
        const described = document.getElementById(ids[0] ?? '');
        // Its text is the detail (it was the label: "F 975.60", no index).
        expect(described?.textContent).toBe(detail);
        // The accessible description computed from the cell.
        expect(screen.getByRole('cell', { description: detail })).toBe(atm);
        // It is in the label, hidden from the page and the reading order;
        // the label shows "F" and the forward only, and its name is the detail.
        const note = screen.getByRole('note', { name: detail });
        expect(described?.parentElement).toBe(note);
        expect(described?.getAttribute('aria-hidden')).toBe('true');
        expect(described?.className).toMatch(/srOnly/);
        expect(note.querySelector('[class*="forwardText"]')?.textContent).toBe(`F ${forward}`);
        // One description in the table, and the id is unique.
        expect(document.querySelectorAll('td[aria-describedby]')).toHaveLength(1);
        expect(document.querySelectorAll(`[id="${ids[0] ?? ''}"]`)).toHaveLength(1);
      });
    }
  }
});

describe('75b: the label and the ATM pill are at least 2 px apart by every box', () => {
  const s = css('OptionsChain.module.css');

  it("the label's text is a block of the chip's 8 px (it was inline: 12 px)", () => {
    const tag = rule(s, '.forwardTag');
    expect(tag).toMatch(/height: 8px;/);
    expect(tag).toMatch(/overflow: hidden;/);
    expect(tag).toMatch(/font: 600 9px\/8px var\(--font-num\);/);
    const text = rule(s, '.forwardText');
    expect(text).toMatch(/display: block;/);
    expect(text).toMatch(/height: 8px;/);
    // The hidden detail sits inside the chip, not under it.
    const hidden = rule(s, '.forwardTag > .srOnly');
    expect(hidden).toMatch(/top: 0;/);
    expect(hidden).toMatch(/left: 0;/);
  });

  it('the pill keeps its 14 px and its 1 px off the line (a transform: rows never move, 68)', () => {
    const pill = rule(s, '.atmPill');
    expect(pill).toMatch(/line-height: 12px;/);
    expect(pill).toMatch(/border: 1px solid var\(--option-atm\);/);
    expect(rule(s, ".table td[data-forward-edge='top'] .atmPill")).toMatch(
      /transform: translateY\(1px\);/,
    );
    expect(rule(s, ".table td[data-forward-edge='bottom'] .atmPill")).toMatch(
      /transform: translateY\(-1px\);/,
    );
    // Nothing that takes height: no margin or padding on the pill's edge rules.
    expect(rule(s, ".table td[data-forward-edge='top'] .atmPill")).not.toMatch(/margin|padding/);
    expect(rule(s, ".table td[data-forward-edge='bottom'] .atmPill")).not.toMatch(/margin|padding/);
  });

  for (const [name, view] of VIEWS) {
    it(`${name}: every box in the label is the chip or inside it`, () => {
      render(view(setup('975.60')));
      const note = screen.getByTestId('forward-line');
      const kids = [...note.children];
      expect(kids).toHaveLength(2);
      expect(kids[0]?.className).toMatch(/forwardText/);
      expect(kids[1]?.className).toMatch(/srOnly/);
    });
  }
  // Measured in Chromium (Playwright, getBoundingClientRect) at 1440 x 757
  // and 768 x 757, device scale 1 and 2, on the Chain view and the Trade
  // strip, F 975.60, 976.64, 982.40 and 984.10: the chip, its text and its
  // hidden detail are all 2.5 px from the pill (the text was 0.5 px), the
  // pixels are the same as before, and every row keeps its top.
});
