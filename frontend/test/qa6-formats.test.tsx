// @vitest-environment jsdom
// QA batch 6 (formats): the Account modal's balance cards (36), the
// ladder's bar scale on a future (38), the smile's strike axis (39), the
// Copy buttons' feedback (40) and the Collateral card's note (43).
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { useRef } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import { AccountModal, CARD_FULL_CHARS } from '../src/ui/AccountModal';
import { COPIED_MS, COPY_HINT_MS, CopyButton, copyKeys } from '../src/ui/CopyButton';
import { Endpoints, type Endpoint } from '../src/ui/Endpoints';
import { Ladder } from '../src/ui/Ladder';
import { strikeLabel } from '../src/ui/OptionsChain';
import { collateralNote } from '../src/ui/Portfolio';
import { X_AXIS_SIZE } from '../src/ui/chart/XYChart';
import { compactShown, showMoney, type Quanta } from '../src/units';
import { definition, FakeNet, FakeTimers, released, type FakeSocket } from './fake';

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const css = (file: string) => readFileSync(join(__dirname, '../src/ui', file), 'utf8');
const ruleOf = (text: string, selector: string) =>
  new RegExp(`${selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')} \\{([^}]*)\\}`).exec(text)?.[1] ??
  '';

const welcome = {
  type: 'welcome',
  protocol: 1,
  feed: 1,
  heartbeatMs: 1000,
  account: 7,
  runId: 'r',
  cashDecimals: 6,
  xyzQuantum: '0.001',
};

describe('QA 36: the balance cards never cut a money value', () => {
  it('compact notation only past the width a card holds, exact and rounded half away from zero', () => {
    expect(CARD_FULL_CHARS).toBe(13);
    expect(compactShown('99,999,999.99', CARD_FULL_CHARS)).toBeNull();
    expect(compactShown('10,099,232.16', CARD_FULL_CHARS)).toBeNull();
    expect(compactShown('100.000', CARD_FULL_CHARS)).toBeNull();
    expect(compactShown('123,456,789.12', CARD_FULL_CHARS)).toBe('123.46M');
    expect(compactShown('100,000,000.00', CARD_FULL_CHARS)).toBe('100.00M');
    expect(compactShown('1,234,567,890.12', CARD_FULL_CHARS)).toBe('1.23B');
    expect(compactShown('-123,454,999.99', CARD_FULL_CHARS)).toBe('-123.45M');
    expect(compactShown('-123,455,000.00', CARD_FULL_CHARS)).toBe('-123.46M');
    // 999.995M rounds to 1000.00M: the next unit.
    expect(compactShown('999,995,000.00', CARD_FULL_CHARS)).toBe('1.00B');
    expect(compactShown('12,345,678.901', CARD_FULL_CHARS)).toBe('12.35M');
    expect(compactShown('—', 0)).toBeNull();
  });

  it('the unit sits on the label row; the amount alone below, with no ellipsis', () => {
    const sheet = css('AccountModal.module.css');
    const value = ruleOf(sheet, '.cardValue');
    expect(value).not.toMatch(/text-overflow|overflow:/);
    expect(value).toMatch(/font-size: 16px/);
    expect(ruleOf(sheet, '.cardHead')).toMatch(/justify-content: space-between/);
  });

  function withBalance(equity: string) {
    const net = new FakeNet();
    const orders = new OrdersClient({
      url: 'u',
      token: 't',
      socket: net.factory,
      timers: new FakeTimers(),
    });
    orders.start();
    net.last().open();
    net.last().emit(welcome);
    render(
      <AccountModal
        user={{
          id: 'u1',
          accountId: 100006,
          senderCompId: 'ACC100006',
          kind: 'guest',
          email: null,
          displayName: null,
          role: 'retail',
          cancelOnDisconnect: true,
          isAdmin: false,
          expiresAt: null,
        }}
        authConfig={null}
        orders={orders}
        onUserChange={() => undefined}
        onClose={() => undefined}
      />,
    );
    act(() => {
      net.last().emit({
        type: 'collateral',
        seq: '9',
        t: '1',
        cash: '10000000000000',
        xyz: '100000',
        equity,
        collateral: '10000000000000',
        im: '0',
        mm: '0',
      });
    });
    return screen.getByRole('region', { name: 'Balance' });
  }

  it("a guest's 10M shows whole, the unit on its own on the label row", () => {
    vi.stubGlobal(
      'fetch',
      vi.fn(() => Promise.resolve(new Response('{"keys":[]}'))),
    );
    const box = withBalance('10099232160000');
    const cards = [...box.querySelectorAll(':scope > div > div')];
    expect(cards.map((c) => c.textContent)).toEqual([
      'EquityUSDC10,099,232.16',
      'AvailableUSDC10,000,000.00',
      'XYZ balanceXYZ100.000',
    ]);
    // Row 1 is the label and the unit; row 2 the amount and nothing else.
    const [head, value] = [...(cards[0]?.children ?? [])];
    expect(head?.textContent).toBe('EquityUSDC');
    expect(value?.textContent).toBe('10,099,232.16');
    expect(value?.getAttribute('title')).toBeNull();
  });

  it('a longer amount is compact, the full value in its title and for screen readers', () => {
    vi.stubGlobal(
      'fetch',
      vi.fn(() => Promise.resolve(new Response('{"keys":[]}'))),
    );
    const box = withBalance('123456789120000');
    const value = [...box.querySelectorAll(':scope > div > div')][0]?.children[1];
    expect(value?.getAttribute('title')).toBe('123,456,789.12 USDC');
    expect(value?.querySelector('[aria-hidden="true"]')?.textContent).toBe('123.46M');
    expect(value?.querySelector('[aria-hidden="true"] + span')?.textContent).toBe('123,456,789.12');
  });
});

describe("QA 38: the ladder scale is in the SIZE column's unit", () => {
  it('a future of 0.01 XYZ contracts: "max 2.50 = 70%", as its rows read', () => {
    const net = new FakeNet();
    const client = new MarketClient({
      url: 'u',
      token: 't',
      socket: net.factory,
      timers: new FakeTimers(),
    });
    client.start();
    const s: FakeSocket = net.last();
    s.open();
    s.emit(welcome);
    client.watch('all');
    const sub = (s.sent as { type: string; id: number }[]).find((m) => m.type === 'subscribe');
    s.emit({ type: 'definitionsEnd', id: sub?.id ?? 0, defSeq: '0' });
    s.emit(
      definition(43, 'XYZ-20270108', 'Future', 1, {
        tick: '0.01',
        lot: '1',
        contractSize: '0.01',
        maxQty: '100000',
      }),
    );
    const lvl = (side: string, price: number, qty: number) => ({
      side,
      price: String(price),
      qty: String(qty),
    });
    s.emit({
      type: 'bookDelta',
      ...released(2),
      instrument: 43,
      instSeq: '1',
      levels: [lvl('bid', 99000, 250), lvl('bid', 98990, 100), lvl('ask', 99010, 250)],
    });
    render(<Ladder store={client.store} id={43} onBars={() => undefined} />);
    expect(screen.getByTestId('bars-scale').textContent).toBe('max 2.50 = 70%');
    const sizes = [...screen.getByLabelText('depth ladder').querySelectorAll('tbody tr')].map(
      (r) => r.children[1]?.textContent,
    );
    expect(sizes).toContain('2.50');
  });
});

describe("QA 39: the smile's strikes read as the chain's", () => {
  it('a strike is whole and grouped by thousands, as the Strike column', () => {
    expect([940, 980, 1000, 1020, 12_500].map(strikeLabel)).toEqual([
      '940',
      '980',
      '1,000',
      '1,020',
      '12,500',
    ]);
  });

  it("the x axis is as tall as its labels, and the lower panels' floor fits a 757 px screen", () => {
    expect(X_AXIS_SIZE).toBeGreaterThanOrEqual(24);
    expect(X_AXIS_SIZE).toBeLessThan(50);
    expect(readFileSync(join(__dirname, '../src/ui/chart/XYChart.tsx'), 'utf8')).toMatch(
      /size: X_AXIS_SIZE,/,
    );
    expect(ruleOf(css('OptionsChain.module.css'), '.lower')).toMatch(/min-height: 150px;/);
    const chain = readFileSync(join(__dirname, '../src/ui/OptionsChain.tsx'), 'utf8');
    expect(chain.match(/xLabel=\{strikeLabel\}/g)).toHaveLength(3);
  });
});

/** A Copy button for the text of a `code` beside it. */
function CopyHarness({ text }: { text: string }) {
  const ref = useRef<HTMLElement>(null);
  return (
    <div>
      <code ref={ref}>{text}</code>
      <CopyButton text={text} target={ref} what="the endpoint" />
    </div>
  );
}

describe('QA 40: Copy always answers', () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });

  const stubClipboard = (writeText: ((t: string) => Promise<void>) | undefined) => {
    const had = Object.getOwnPropertyDescriptor(navigator, 'clipboard');
    Object.defineProperty(navigator, 'clipboard', {
      value: writeText === undefined ? undefined : { writeText },
      configurable: true,
    });
    return () => {
      if (had) Object.defineProperty(navigator, 'clipboard', had);
      else Reflect.deleteProperty(navigator, 'clipboard');
    };
  };
  const live = () => document.querySelector('[aria-live="polite"]')?.textContent;

  it('the copy keys by platform', () => {
    expect(copyKeys('MacIntel')).toBe('⌘C');
    expect(copyKeys('macOS')).toBe('⌘C');
    expect(copyKeys('iPhone')).toBe('⌘C');
    expect(copyKeys('Win32')).toBe('Ctrl+C');
    expect(copyKeys('Linux x86_64')).toBe('Ctrl+C');
  });

  it('copied: "Copied ✓" for 1.5 s, announced politely', async () => {
    const write = vi.fn(() => Promise.resolve());
    const restore = stubClipboard(write);
    try {
      render(<CopyHarness text="wss://x/ws" />);
      const button = screen.getByRole('button');
      expect(button.textContent).toBe('Copy');
      expect(live()).toBe('');
      await act(async () => {
        fireEvent.click(button);
        await Promise.resolve();
      });
      expect(write).toHaveBeenCalledWith('wss://x/ws');
      expect(button.textContent).toBe('Copied ✓');
      expect(live()).toBe('Copied the endpoint');
      expect(COPIED_MS).toBe(1500);
      act(() => {
        vi.advanceTimersByTime(COPIED_MS - 1);
      });
      expect(button.textContent).toBe('Copied ✓');
      act(() => {
        vi.advanceTimersByTime(1);
      });
      expect(button.textContent).toBe('Copy');
      expect(live()).toBe('');
    } finally {
      restore();
    }
  });

  it('a refused write (permission denied) selects the text and says which keys copy it', async () => {
    const restore = stubClipboard(() =>
      Promise.reject(new DOMException('Write permission denied.', 'NotAllowedError')),
    );
    try {
      render(<CopyHarness text="wss://x/ws" />);
      const button = screen.getByRole('button');
      await act(async () => {
        fireEvent.click(button);
        await Promise.resolve();
        await Promise.resolve();
      });
      expect(button.textContent).toMatch(/^Press (⌘C|Ctrl\+C)$/);
      expect(live()).toMatch(/^The endpoint selected: press (⌘C|Ctrl\+C) to copy$/);
      expect(String(window.getSelection())).toBe('wss://x/ws');
      act(() => {
        vi.advanceTimersByTime(COPY_HINT_MS);
      });
      expect(button.textContent).toBe('Copy');
    } finally {
      restore();
    }
  });

  it('no clipboard API (plain http): the button is there and selects the full URL', async () => {
    const restore = stubClipboard(undefined);
    try {
      const list: Endpoint[] = [
        { protocol: 'WebSocket', url: 'x.test/ws', transport: 'WSS', copy: 'wss://x.test/ws' },
      ];
      render(<Endpoints list={list} />);
      const button = screen.getByRole('button', { name: 'copy the WebSocket endpoint' });
      expect(screen.getByText('x.test/ws')).toBeTruthy();
      await act(async () => {
        fireEvent.click(button);
        await Promise.resolve();
      });
      expect(button.textContent).toMatch(/^Press /);
      // The full URL, with its scheme, is shown and selected for the keys.
      expect(screen.getByText('wss://x.test/ws').tagName).toBe('CODE');
      expect(String(window.getSelection())).toBe('wss://x.test/ws');
      expect(live()).toMatch(/^The WebSocket endpoint selected/);
      act(() => {
        vi.advanceTimersByTime(COPY_HINT_MS);
      });
      expect(screen.getByText('x.test/ws').tagName).toBe('CODE');
    } finally {
      restore();
    }
  });
});

describe('QA 43: the Collateral note says what counts', () => {
  const money = (v: bigint) => showMoney(v as Quanta, 6);
  it('the cash, and the XYZ held as not collateral (no haircut on any profile)', () => {
    expect(
      collateralNote(
        {
          cash: 10_000_000_000_000n as Quanta,
          collateral: 10_000_000_000_000n as Quanta,
          xyz: 100_000n as Quanta,
        },
        money,
        '100.000',
      ),
    ).toBe('10,000,000.00 USDC · 100.000 XYZ (not collateral)');
  });

  it("the positions' part when it shows, so the parts add up to the figure", () => {
    const c = (cash: bigint, collateral: bigint, xyz = 0n) => ({
      cash: cash as Quanta,
      collateral: collateral as Quanta,
      xyz: xyz as Quanta,
    });
    expect(collateralNote(c(1_000_000_000n, 1_012_340_000n), money, '0.000')).toBe(
      '1,000.00 USDC + 12.34 positions',
    );
    expect(collateralNote(c(1_000_000_000n, 987_660_000n, 2_500n), money, '2.500')).toBe(
      '1,000.00 USDC − 12.34 positions · 2.500 XYZ (not collateral)',
    );
    // A part under a cent shows no "+ 0.00".
    expect(collateralNote(c(1_000_000_000n, 1_000_000_004n), money, '0.000')).toBe('1,000.00 USDC');
  });
});
