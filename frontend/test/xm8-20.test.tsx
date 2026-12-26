// @vitest-environment jsdom
// XM8-20: the phone header, print, the protocol mismatch card, text
// spacing on the KPI labels and the stale dimming's contrast.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { act, cleanup, fireEvent, render, renderHook, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { nextPollDelay, type StatusRead } from '../src/client/status';
import type { AdlView } from '../src/store/account';
import type { Instrument } from '../src/store/market';
import { publishedFromWire } from '../src/units';
import { adlText, liquidationNotice, liquidationText, outcomeText } from '../src/ui/liquidation';
import { installPrintTheme, useThemeName } from '../src/ui/theme';
import { useLayoutEffect } from 'react';
import { usePublicStatus } from '../src/ui/hooks';
import { staleAge, TokenGate } from '../src/ui/TokenGate';
import { rejectText } from '../src/ui/rejects';
import { OrdersClient } from '../src/client/orders';
import type { MarketStore } from '../src/store/market';
import {
  AccountEvents,
  LIQUIDATION_NOTE,
  liquidationWarning,
  TicketPanel,
} from '../src/ui/Trading';
import { FakeNet, FakeTimers } from './fake';

afterEach(cleanup);

const css = (f: string) => readFileSync(join(process.cwd(), 'src/ui', f), 'utf8');
/** The body of the first `@media <query> {` block that contains `needle`. */
const media = (text: string, query: string, needle: string): string => {
  let at = text.indexOf(`@media ${query} {`);
  while (at >= 0) {
    let depth = 0;
    let end = at;
    for (let k = text.indexOf('{', at); k < text.length; k += 1) {
      if (text[k] === '{') depth += 1;
      if (text[k] === '}') depth -= 1;
      if (depth === 0) {
        end = k;
        break;
      }
    }
    const body = text.slice(at, end);
    if (body.includes(needle)) return body;
    at = text.indexOf(`@media ${query} {`, end);
  }
  return '';
};

describe('the protocol mismatch card says which side is behind', () => {
  it('the venue ahead: the page is older', () => {
    render(<TokenGate onToken={() => undefined} error="Unsupported" sentProtocol={2} />);
    const card = screen.getByRole('region', { name: 'reload needed' });
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Reload' }));
    expect(card.textContent).toMatch(/This page is older than the venue it connects to\. Reload/);
  });

  it('the venue behind: the page is not called older', () => {
    render(<TokenGate onToken={() => undefined} error="Unsupported" sentProtocol={0} />);
    expect(screen.getByRole('region', { name: 'reload needed' }).textContent).toMatch(
      /are of different versions\. Reload/,
    );
  });
});

describe('the phone header never overlaps', () => {
  const app = css('App.module.css');
  it('under 640 px the quote keeps its width, so the symbol gives way', () => {
    expect(media(app, '(width < 640px)', '.quote')).toMatch(/\.quote \{\s*flex: none;/);
  });
  it('under 420 px the header drops the brand, under 540 px the time left, never the phase word', () => {
    const b = media(app, '(width < 420px)', '.brand');
    expect(b).toMatch(/\.bar \.brand \{\s*display: none;/);
    expect(media(app, '(width < 540px)', '.countdown')).toMatch(
      /\.bar \.countdown \{\s*display: none;/,
    );
  });
  it('under 540 px the header pill shows its phase word, not only a dot (rendered)', () => {
    // The narrow block's rules, applied to a pill in the header and one on
    // the login card (jsdom does not evaluate media queries: the block is
    // applied as if the width matched).
    const block = media(app, '(width < 540px)', '.countdown');
    const rules = block.slice(block.indexOf('{') + 1);
    const style = document.createElement('style');
    style.textContent = rules;
    document.head.append(style);
    const pill = (where: string) => `
      <div class="${where}"><span class="runState"><span class="runStatus" role="status">
        <span class="dot"></span><span class="overline">Sealing</span>
      </span><span class="countdown">19:42</span></span></div>`;
    document.body.innerHTML = pill('bar') + pill('loginCard');
    const [header, login] = [...document.querySelectorAll('.runState')];
    const shown = (e: Element | null | undefined) => {
      const c = getComputedStyle(e as Element);
      return c.display !== 'none' && c.position !== 'absolute' && c.width !== '1px';
    };
    expect(shown(header?.querySelector('.overline'))).toBe(true);
    expect(shown(header?.querySelector('.countdown'))).toBe(false);
    expect(shown(login?.querySelector('.overline'))).toBe(true);
    expect(shown(login?.querySelector('.countdown'))).toBe(true);
    style.remove();
    document.body.innerHTML = '';
  });
  it('under 380 px the chevron goes, under 360 px the stream count', () => {
    expect(media(app, '(width < 380px)', '.selector')).toMatch(/display: none/);
    expect(media(app, '(width < 360px)', '.streamSummary')).toMatch(/display: none/);
  });
});

describe('print', () => {
  it('prints in the light palette whatever the theme, and back after', () => {
    const root = document.createElement('div');
    root.dataset['theme'] = 'cvd';
    const stop = installPrintTheme(window, root);
    // The charts redraw on a theme change (useThemeName watches it).
    window.dispatchEvent(new Event('beforeprint'));
    expect(root.dataset['theme']).toBe('light');
    window.dispatchEvent(new Event('afterprint'));
    expect(root.dataset['theme']).toBe('cvd');
    stop();
    window.dispatchEvent(new Event('beforeprint'));
    expect(root.dataset['theme']).toBe('cvd');
  });
  it('a theme chosen during the print stays after it', () => {
    const root = document.createElement('div');
    root.dataset['theme'] = 'dark';
    const stop = installPrintTheme(window, root);
    window.dispatchEvent(new Event('beforeprint'));
    root.dataset['theme'] = 'cvd'; // another tab, meanwhile
    window.dispatchEvent(new Event('afterprint'));
    expect(root.dataset['theme']).toBe('cvd');
    stop();
  });
  it('what draws by the theme sees the print theme before the print (rendered)', async () => {
    const root = document.documentElement;
    root.dataset['theme'] = 'dark';
    const stop = installPrintTheme(window, root);
    const seen: string[] = [];
    function Probe() {
      const theme = useThemeName();
      useLayoutEffect(() => {
        seen.push(theme);
      }, [theme]);
      return <span>{theme}</span>;
    }
    render(<Probe />);
    await act(async () => {
      window.dispatchEvent(new Event('beforeprint'));
      await Promise.resolve();
    });
    // The charts rebuild (XYChart) or repaint (the candle chart) in a
    // layout effect on this change.
    expect(seen).toEqual(['dark', 'light']);
    await act(async () => {
      window.dispatchEvent(new Event('afterprint'));
      await Promise.resolve();
    });
    expect(seen).toEqual(['dark', 'light', 'dark']);
    stop();
  });
  it('the ladder prints each side whole, not hung from the panel bottom', () => {
    const b = media(css('Book.module.css'), 'print', '.ladder');
    expect(b).toMatch(/\.ladder\[data-show='both'\] \{\s*height: auto;/);
    expect(b).toMatch(/flex: none;/);
  });
  it('the margin health bar is drawn with borders', () => {
    const p = media(css('Portfolio.module.css'), 'print', '.healthBar');
    expect(p).toMatch(/border-top: 8px solid;/);
    expect(p).toMatch(/border-left: 3px solid var\(--text-primary\);/);
  });
  it('the Trade page says the ticket is not printed', () => {
    const app = css('App.module.css');
    expect(app).toMatch(/\.printOnly \{\s*display: none;/);
    expect(media(app, 'print', '.printOnly')).toMatch(/\.printOnly \{\s*display: block;/);
    expect(readFileSync(join(process.cwd(), 'src/ui/App.tsx'), 'utf8')).toMatch(
      /className=\{styles\.printOnly\}>\s*The order ticket and the stop form are not printed/,
    );
  });
});

describe('text spacing: a KPI label wraps, never truncates', () => {
  it('no ellipsis on the label', () => {
    const p = css('Portfolio.module.css');
    const rule = /\.cardLabelText \{([^}]*)\}/.exec(p)?.[1] ?? '';
    expect(rule).toMatch(/white-space: normal;/);
    expect(rule).not.toMatch(/ellipsis|overflow: hidden/);
  });
  it('nor the note under a figure', () => {
    const note = /\.cards \.cardNote \{([^}]*)\}/.exec(css('Portfolio.module.css'))?.[1] ?? '';
    expect(note).not.toMatch(/ellipsis|nowrap/);
  });
});

describe('the stale chart figures and labels keep AA, labels dimmer', () => {
  const app = css('App.module.css');
  const hex = (v: string) => {
    const n = v.replace('#', '');
    const digit = (c: string) => '0123456789abcdef'.indexOf(c.toLowerCase());
    return [0, 2, 4].map((i) => (digit(n[i] ?? '0') * 16 + digit(n[i + 1] ?? '0')) / 255);
  };
  const lum = (v: string) => {
    const [r, g, b] = hex(v).map((c) => (c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4));
    return 0.2126 * (r ?? 0) + 0.7152 * (g ?? 0) + 0.0722 * (b ?? 0);
  };
  const ratio = (a: string, b: string) => {
    const [x, y] = [lum(a), lum(b)].sort((p, q) => q - p);
    return ((x ?? 0) + 0.05) / ((y ?? 0) + 0.05);
  };
  const tokens = css('tokens.css');
  const block = (selector: string) => {
    const at = tokens.indexOf(selector);
    return tokens.slice(at, tokens.indexOf('}', at));
  };
  const token = (b: string, name: string) => {
    const m = new RegExp(`${name}: (#[0-9a-fA-F]{6})`).exec(b);
    if (m === null) throw new Error(name);
    return m[1] as string;
  };
  for (const [theme, selector] of [
    ['dark', ":root[data-theme='cvd'] {\n"],
    ['light', ":root[data-theme='light'] {"],
  ] as const) {
    it(`${theme}: figures (secondary) and labels (muted) on the panel`, () => {
      const b = block(selector);
      const panel = token(b, '--bg-panel');
      const figure = ratio(token(b, '--text-secondary'), panel);
      const label = ratio(token(b, '--text-muted'), panel);
      expect(label).toBeGreaterThanOrEqual(4.5);
      expect(figure).toBeGreaterThan(label);
    });
  }
  it('every figure turns secondary and italic, every label muted', () => {
    expect(app).toMatch(
      /\[data-chart-figures\] :not\(\[data-figure\]\) \{\s*color: var\(--text-muted\) !important;/,
    );
    expect(app).toMatch(
      /\[data-chart-figures\] \[data-figure\] \{\s*color: var\(--text-secondary\) !important;\s*font-style: italic;/,
    );
  });
});

describe('the stale dimming keeps live controls at AA', () => {
  it('the chart dims its canvas only, not its toolbar', () => {
    const app = css('App.module.css');
    expect(app).toMatch(/\.chartPanel\[data-stale='true'\] canvas \{\s*opacity: 0\.55;/);
    expect(app).not.toMatch(/\.chartPanel\[data-stale='true'\] > :not/);
  });
  it('the ladder greys its figures and fades its bars, with no opacity on text', () => {
    const b = css('Book.module.css');
    expect(b).not.toMatch(/\.scroll\[data-stale='true'\] \{\s*opacity/);
    expect(b).toMatch(/--book-buy-depth: color-mix/);
    expect(b).toMatch(/color: var\(--text-secondary\) !important;/);
  });
});

describe('the login pill marks a status it can no longer read', () => {
  it('after 2 failed reads: "Last known: Live", with the age; a good read clears it', async () => {
    vi.useFakeTimers();
    vi.setSystemTime(1_000_000);
    const reads: StatusRead[] = [
      { kind: 'ok', status: { phase: 'live', runId: '7f3a0142', sealed: false } },
      { kind: 'retry' },
      { kind: 'retry' },
      { kind: 'ok', status: { phase: 'live', runId: '7f3a0142', sealed: false } },
    ];
    let n = 0;
    const read = () => Promise.resolve(reads[Math.min(n++, reads.length - 1)] as StatusRead);
    render(<TokenGate onToken={() => undefined} error={null} readPublicStatus={read} />);
    // To the next read, and its answer.
    const step = async () => {
      const at = n;
      for (let k = 0; k < 120 && n === at; k += 1) {
        await act(async () => {
          await vi.advanceTimersByTimeAsync(1000);
        });
      }
      await act(async () => {
        await vi.advanceTimersByTimeAsync(0);
      });
    };
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(screen.getByRole('status', { name: 'run live' })).toBeTruthy();
    await step(); // one failure: still shown as current
    expect(n).toBe(2);
    expect(screen.queryByRole('status', { name: /^last known/ })).toBeNull();
    await step(); // two in a row: stale
    expect(n).toBe(3);
    const stale = screen.getByRole('status', { name: 'last known run status: live' });
    // Only the change is announced: the ticking age is visible text beside
    // the live region, not in it (nor in a title).
    expect(stale.textContent).toBe('Last known: Live');
    expect(stale.parentElement?.textContent).toMatch(/^Last known: Liverun 7f3a·0142 · \d+ s ago$/);
    expect(stale.parentElement?.title).toBe('');
    await step(); // a good read
    expect(screen.getByRole('status', { name: 'run live' })).toBeTruthy();
    expect(screen.queryByRole('status', { name: /^last known/ })).toBeNull();
    vi.useRealTimers();
  });

  it("the age stays on the wall clock when the card's clock changes (refused token, Cancel)", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(1_000_000_000);
    const reads: StatusRead[] = [
      { kind: 'ok', status: { phase: 'live', runId: '7f3a0142', sealed: false } },
      { kind: 'retry' },
    ];
    let n = 0;
    const read = () => Promise.resolve(reads[Math.min(n++, reads.length - 1)] as StatusRead);
    // The login page: the card's clock is the wall.
    const view = render(
      <TokenGate onToken={() => undefined} error={null} readPublicStatus={read} now={Date.now} />,
    );
    const at = async (ms: number) => {
      await act(async () => {
        await vi.advanceTimersByTimeAsync(ms);
      });
    };
    await at(0);
    // A token sent and refused: the card's clock is now the page's
    // monotonic one (a few seconds since load).
    view.rerender(
      <TokenGate
        onToken={() => undefined}
        error="refused"
        readPublicStatus={read}
        now={() => 3_000}
      />,
    );
    await at(40_000); // two failed reads: stale
    await at(10); // the age's first tick
    const age = () =>
      screen.getByRole('status', { name: /^last known/ }).parentElement?.textContent ?? '';
    // A sane age: 1 to 59 s, not "0 s" frozen nor millions of minutes.
    expect(age()).toMatch(/ · ([1-9]|[1-5]\d) s ago$/);
    // Cancel: the card's clock is the wall again; the age does not jump.
    view.rerender(
      <TokenGate onToken={() => undefined} error={null} readPublicStatus={read} now={Date.now} />,
    );
    await at(60_000);
    expect(age()).toMatch(/ · (1|2) min ago$/);
    vi.useRealTimers();
  });

  it('a failure on the 15 s login poll is retried after 2 s, then doubling', () => {
    expect(nextPollDelay(null, { kind: 'retry' }, 15_000)).toBe(2_000);
    expect(nextPollDelay(2_000, { kind: 'retry' }, 15_000)).toBe(4_000);
  });

  it('words the age', () => {
    expect(staleAge(0, 5_000)).toBe('5 s ago');
    expect(staleAge(0, 125_000)).toBe('2 min ago');
    expect(staleAge(null, 5_000)).toBeNull();
  });

  it('a refused read (403, 404) marks the pill stale at once: polling has stopped', async () => {
    vi.useFakeTimers();
    const reads: StatusRead[] = [
      { kind: 'ok', status: { phase: 'live', runId: '7f3a0142', sealed: false } },
      { kind: 'fatal' },
    ];
    let n = 0;
    const read = () => Promise.resolve(reads[Math.min(n++, reads.length - 1)] as StatusRead);
    render(<TokenGate onToken={() => undefined} error={null} readPublicStatus={read} />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(screen.getByRole('status', { name: 'run live' })).toBeTruthy();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(15_000);
    });
    expect(n).toBe(2);
    expect(screen.getByRole('status', { name: 'last known run status: live' })).toBeTruthy();
    vi.useRealTimers();
  });

  it('after a seal answer, the first failure is retried after 2 s too', async () => {
    vi.useFakeTimers();
    const reads: StatusRead[] = [
      { kind: 'ok', status: { phase: 'sealing', runId: 'r', sealed: true } },
      { kind: 'retry' },
      { kind: 'retry' },
    ];
    let n = 0;
    const read = vi.fn(() => Promise.resolve(reads[Math.min(n++, reads.length - 1)] as StatusRead));
    renderHook(() => usePublicStatus(true, 15_000, read, 'seal-then-fail'));
    const at = async (ms: number) => {
      await act(async () => {
        await vi.advanceTimersByTimeAsync(ms);
      });
    };
    await at(0);
    expect(n).toBe(1);
    await at(15_000); // the seal's slow poll
    expect(n).toBe(2);
    await at(1_900);
    expect(n).toBe(2);
    await at(200); // 2 s after the first failure, not 15 or 30
    expect(n).toBe(3);
    vi.useRealTimers();
  });
});

const perp = {
  id: 42,
  symbol: 'XYZ-PERP',
  kind: 'Perpetual',
  tick: publishedFromWire('0.5'),
  lot: publishedFromWire('0.01'),
  contractSize: publishedFromWire('1'),
  minQty: 1n,
  maxQty: 1000n,
  status: 'Active',
} as unknown as Instrument;

describe('liquidation and ADL in words', () => {
  it('every outcome is a sentence, never an enum name', () => {
    for (const o of [
      'recovered',
      'open',
      'uncovered',
      'planUnavailable',
      'closedCovered',
      'closedByAdl',
    ] as const) {
      const t = outcomeText(o);
      expect(t).toMatch(/^the /);
      expect(t).not.toMatch(/[a-z][A-Z]/);
    }
    expect(outcomeText('none')).toBe('');
  });

  it('the liquidation line', () => {
    const at = { t: 0n, seq: 1n };
    expect(liquidationText(null)).toBe('Not in liquidation');
    expect(liquidationText({ ...at, state: 'started', outcome: 'none' })).toBe(
      'Liquidation started',
    );
    expect(liquidationText({ ...at, state: 'started', outcome: 'open' })).toBe(
      'In liquidation: the account is still below maintenance; the venue tries again at the next mark',
    );
    expect(liquidationText({ ...at, state: 'ended', outcome: 'closedByAdl' })).toBe(
      'Liquidation ended: the positions were closed by auto-deleveraging (ADL)',
    );
  });

  it('the notice above the positions when the account was liquidated', () => {
    const at = { t: 0n, seq: 1n };
    expect(liquidationNotice(null)).toBeNull();
    expect(liquidationNotice({ ...at, state: 'started', outcome: 'none' })).toMatch(
      /^Your account is in liquidation: .* Account events\.$/,
    );
    // QA N35: a pass that left work is a liquidation in progress, never an
    // ended one; the account back above maintenance ends it.
    const open = liquidationNotice({ ...at, state: 'started', outcome: 'open' });
    expect(open).toMatch(/^Your account is in liquidation: .* tries again at the next mark\. /);
    expect(open).not.toMatch(/ended/);
    expect(liquidationNotice({ ...at, state: 'ended', outcome: 'recovered' })).toBe(
      'A liquidation of your account ended: the account is healthy again. Its closing fills are in Account events.',
    );
    expect(liquidationNotice({ ...at, state: 'ended', outcome: 'closedCovered' })).toBe(
      'A liquidation of your account ended: the positions were closed and the insurance fund covered the loss. Its closing fills are in Account events.',
    );
  });

  it("an ADL close: the report's side is the position's before the close", () => {
    // As the gateway sends it: a long of 5.00, 3.00 closed, 2.00 left.
    const x = {
      acctSeq: 1n,
      t: 0n,
      instrument: 42,
      side: 'buy',
      lots: 300n,
      position: 200n,
      cash: 2_018_760_000n,
      atMark: true,
      replayed: false,
    } as unknown as AdlView;
    expect(adlText(x, perp, 6)).toBe(
      '3.00 of a long XYZ-PERP position at the mark, cash +2,018.76 USDC; 2.00 left',
    );
    // A short of 3.00 closed whole, paying cash.
    expect(
      adlText(
        { ...x, side: 'sell', position: 0n, cash: -1_500_000n as AdlView['cash'], atMark: false },
        perp,
        6,
      ),
    ).toBe('3.00 of a short XYZ-PERP position, cash -1.50 USDC');
    expect(adlText({ ...x, cash: 0n as AdlView['cash'], position: 0n }, perp, 6)).toMatch(
      /cash 0\.00 USDC$/,
    );
  });
});

describe('the ticket while the account is in liquidation', () => {
  it('warns on an order that grows the position here; the venue decides', () => {
    const refused = "the venue refuses it unless it reduces the account's risk.";
    // Long 3.00: closing up to 3.00 is fine.
    expect(liquidationWarning(perp, 'sell', '3', 300n)).toBeNull();
    expect(liquidationWarning(perp, 'sell', '1.5', 300n)).toBeNull();
    expect(liquidationWarning(perp, 'buy', '1', 300n)).toBe(
      `This grows your XYZ-PERP long: ${refused}`,
    );
    expect(liquidationWarning(perp, 'sell', '4', 300n)).toBe(
      `This is more than your 3.00 long and opens the other side: ${refused}`,
    );
    // Short 2.00.
    expect(liquidationWarning(perp, 'buy', '2', -200n)).toBeNull();
    expect(liquidationWarning(perp, 'sell', '1', -200n)).toMatch(/grows your XYZ-PERP short/);
    // Nothing held here: a hedge, perhaps.
    expect(liquidationWarning(perp, 'buy', '1', 0n)).toBe(
      `This opens a XYZ-PERP position: ${refused}`,
    );
    const spot = { ...perp, kind: 'Spot', symbol: 'XYZ/USDC' } as unknown as Instrument;
    expect(liquidationWarning(spot, 'sell', '1', 0n)).toBeNull();
    expect(liquidationWarning(spot, 'buy', '1', 0n)).toMatch(/^This buys XYZ/);
  });

  it('the note says why and suggests market or IOC; ReduceOnly names liquidation', () => {
    expect(LIQUIDATION_NOTE).toMatch(
      /in liquidation: the venue accepts only orders that reduce its risk/,
    );
    expect(LIQUIDATION_NOTE).toMatch(/market or IOC/);
    expect(rejectText('ReduceOnly').text).toMatch(/in liquidation/);
  });
});

describe('the ticket in liquidation, rendered', () => {
  const E = '1806048000000000000';
  const stored = (acctSeq: number) => ({
    acctSeq: String(acctSeq),
    seq: String(100 + acctSeq),
    index: 0,
    t: E,
    session: 3,
    replayed: false,
  });
  const ticketPerp = {
    id: 42,
    symbol: 'XYZ-PERP',
    kind: 'Perpetual',
    underlying: 'XYZ',
    quote: 'USDC',
    tick: publishedFromWire('0.5'),
    lot: publishedFromWire('0.01'),
    contractSize: publishedFromWire('1'),
    minQty: 1n,
    maxQty: 200n,
    expiry: 0n,
    strike: publishedFromWire('0'),
    putCall: 'None',
    status: 'Active',
  } as unknown as Instrument;
  const market = {
    instrument: (id: number) => (id === 42 ? ticketPerp : undefined),
    mark: () => null,
    trades: () => [],
    subscribe: () => () => undefined,
    version: () => 0,
  } as unknown as MarketStore;
  function setup(lots: string) {
    const net = new FakeNet();
    const orders = new OrdersClient({
      url: 'u',
      token: 't',
      socket: net.factory,
      timers: new FakeTimers(),
    });
    orders.start();
    const s = net.last();
    s.open();
    s.emit({
      type: 'welcome',
      protocol: 1,
      feed: 1,
      heartbeatMs: 1000,
      account: 7,
      runId: 'r',
      cashDecimals: 6,
      xyzQuantum: '0.001',
    });
    act(() => {
      orders.openSession('off');
      s.emit({
        type: 'sessionInfo',
        session: 3,
        account: 7,
        cod: 'off',
        cashDecimals: 6,
        xyzQuantum: '0.001',
      });
      s.emit({ type: 'position', seq: '1', t: E, instrument: 42, lots });
    });
    const liquidate = (n: number, state = 'started', outcome = 'none') => {
      act(() => {
        s.emit({ type: 'liquidationStatus', ...stored(n), state, outcome });
      });
    };
    return { orders, s, liquidate };
  }
  const pressed = (name: RegExp) =>
    screen.getByRole('button', { name }).getAttribute('aria-pressed');
  const send = () => screen.getByRole('button', { name: /^(Buy|Sell) \d/ });

  it('prefills the closing market IOC, clamped to the maximum, and warns without blocking', () => {
    const { orders, liquidate } = setup('300'); // long 3.00, max per order 2.00
    render(<TicketPanel orders={orders} instrument={ticketPerp} />);
    liquidate(1);
    expect(pressed(/^Sell \//)).toBe('true');
    expect(pressed(/^Market$/)).toBe('true');
    expect(screen.getByLabelText<HTMLInputElement>('quantity').value).toBe('2.00');
    expect(screen.getByText(LIQUIDATION_NOTE)).toBeTruthy();
    expect(send().hasAttribute('disabled')).toBe(false);
    expect(screen.queryByText(/This grows your/)).toBeNull();
    // The user turns it into a buy: still sendable, with the warning under
    // Send and named by it.
    fireEvent.click(screen.getByRole('button', { name: /^Buy \// }));
    const warning = screen.getByText(/^This grows your XYZ-PERP long/);
    expect(send().hasAttribute('disabled')).toBe(false);
    expect(send().getAttribute('aria-describedby')).toContain(warning.id);
  });

  it('applies once per liquidation: edits survive renders and remounts', () => {
    const { orders, liquidate } = setup('-50'); // short 0.50
    const first = render(<TicketPanel orders={orders} instrument={ticketPerp} />);
    liquidate(1);
    expect(pressed(/^Buy \//)).toBe('true');
    fireEvent.change(screen.getByLabelText('quantity'), { target: { value: '0.25' } });
    first.unmount();
    render(<TicketPanel orders={orders} instrument={ticketPerp} />);
    // A remount does not prefill again (the user's ticket state is the
    // panel's own, so it starts fresh, but on the defaults, not the close).
    expect(pressed(/^Market$/)).not.toBe('true');
    // The next passes of the same liquidation do not (QA N35)...
    liquidate(2, 'started', 'open');
    liquidate(3);
    expect(pressed(/^Market$/)).not.toBe('true');
    // ...a new liquidation does.
    liquidate(4, 'ended', 'recovered');
    liquidate(5);
    expect(pressed(/^Market$/)).toBe('true');
    expect(screen.getByLabelText<HTMLInputElement>('quantity').value).toBe('0.50');
  });

  it('an edit survives later frames, and a position that comes late is prefilled', () => {
    const { orders, s, liquidate } = setup('0'); // nothing held yet
    render(<TicketPanel orders={orders} instrument={ticketPerp} />);
    liquidate(1);
    expect(pressed(/^Market$/)).not.toBe('true'); // nothing to close
    act(() => {
      s.emit({ type: 'position', seq: '2', t: E, instrument: 42, lots: '150' });
    });
    expect(pressed(/^Sell \//)).toBe('true');
    expect(pressed(/^Market$/)).toBe('true');
    expect(screen.getByLabelText<HTMLInputElement>('quantity').value).toBe('1.50');
    fireEvent.change(screen.getByLabelText('quantity'), { target: { value: '0.25' } });
    act(() => {
      s.emit({ type: 'position', seq: '3', t: E, instrument: 42, lots: '140' });
    });
    expect(screen.getByLabelText<HTMLInputElement>('quantity').value).toBe('0.25');
  });

  it('the ADL close reads on the page as on the wire', () => {
    const { orders, s } = setup('500');
    render(<AccountEvents orders={orders} market={market} />);
    act(() => {
      s.emit({
        type: 'adlClose',
        ...stored(4),
        instrument: 42,
        side: 'buy', // the position's side before the close: a long
        lots: '300',
        position: '200',
        cash: '2018760000',
        atMark: true,
      });
    });
    // The same row as Portfolio's: an ADL close chip, then the close in words.
    expect(screen.getByText('ADL close')).toBeTruthy();
    expect(screen.getByText(/^3\.00 of a long XYZ-PERP position at the mark/).textContent).toMatch(
      /cash \+2,018\.76 USDC; 2\.00 left$/,
    );
  });

  it('skips spot, and announces the start once', () => {
    const { orders, liquidate } = setup('300');
    const spot = { ...ticketPerp, kind: 'Spot', symbol: 'XYZ/USDC' } as unknown as Instrument;
    render(
      <>
        <TicketPanel orders={orders} instrument={spot} />
        <AccountEvents orders={orders} market={market} />
      </>,
    );
    liquidate(1);
    expect(pressed(/^Market$/)).not.toBe('true');
    const live = screen.getAllByRole('status').filter((e) => /liquidation/i.test(e.textContent));
    expect(live.length).toBe(1);
  });
});
