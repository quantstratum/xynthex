// @vitest-environment jsdom
// XM8-07: the chain beside an option, the login run pill, the login page
// at narrow widths, and the theme across tabs.
const plots = vi.hoisted(() => ({ opts: [] as { height: number; axes: { space?: number }[] }[] }));
vi.mock('uplot', () => ({
  default: class {
    static pxRatio = 1;
    constructor(o: { height: number; axes: { space?: number }[] }) {
      plots.opts.push(o);
    }
    setData() {}
    setSize() {}
    redraw() {}
    destroy() {}
  },
}));

import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { act, cleanup, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import type { StatusRead } from '../src/client/status';
import { CompactChain, TERM_Y_SPACE, TermStructure } from '../src/ui/OptionsChain';
import { RunStatePill, statusPillPhase } from '../src/ui/RunPill';
import { XYChart } from '../src/ui/chart/XYChart';
import { followThemeAcrossTabs } from '../src/ui/theme';
import { LOGIN_STATUS_MS, TokenGate } from '../src/ui/TokenGate';
import { definition, FakeNet, FakeTimers, forward, released } from './fake';

afterEach(cleanup);

const EXPIRY = '1806048000000000000';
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

describe('the chain beside an option on the Trade screen', () => {
  it('shows marks and the strike at display precision, with the expiry strip, no native select', () => {
    const net = new FakeNet();
    const timers = new FakeTimers();
    const market = new MarketClient({ url: 'u', token: 't', socket: net.factory, timers });
    market.start();
    const s = net.last();
    s.open();
    s.emit(welcome);
    market.watch('all');
    const sub = (s.sent as { type: string; id: number }[]).find((m) => m.type === 'subscribe');
    s.emit({ type: 'definitionsEnd', id: sub?.id ?? 0, defSeq: '0' });
    for (const [id, pc] of [
      [10, 'Call'],
      [11, 'Put'],
    ] as const)
      s.emit(
        definition(id, `XYZ-20270326-1500-${pc[0]}`, 'Option', 1, {
          expiry: EXPIRY,
          strike: '1500',
          putCall: pc,
          tick: '0.01',
        }),
      );
    const orders = new OrdersClient({
      url: 'u',
      token: 't',
      socket: new FakeNet().factory,
      timers,
    });
    render(
      <CompactChain
        market={market}
        orders={orders}
        expiry={BigInt(EXPIRY)}
        selected={10}
        onSelect={() => undefined}
        onTrade={() => undefined}
      />,
    );
    act(() => {
      market.watch('reference');
      s.emit(forward(EXPIRY, '1500'));
    });
    act(() => {
      s.emit({
        type: 'mark',
        ...released(4),
        instrument: 10,
        instSeq: '1',
        eventT: '4',
        value: '1236.198576',
      });
    });
    const chain = screen.getByRole('region', { name: 'option chain' });
    // Grouped, at the price decimals: not the raw 1236.198576.
    expect(chain.textContent).toContain('1,236.20');
    expect(chain.textContent).not.toContain('1236.198576');
    expect(chain.textContent).toContain('1,500');
    expect(screen.getByRole('group', { name: 'expiry' })).toBeTruthy();
    expect(chain.querySelector('select[aria-label="expiry"]')).toBeNull();
  });
});

describe('the login run pill', () => {
  const read = (r: StatusRead) => () => Promise.resolve(r);

  it('maps the public status to the pill phase; nothing to show without one', () => {
    const s = { runId: 'r', sealed: false } as const;
    expect(statusPillPhase({ ...s, phase: 'live' })).toBe('live');
    expect(statusPillPhase({ ...s, phase: 'ended' })).toBe('sealing');
    expect(statusPillPhase({ ...s, phase: null })).toBeNull();
    expect(statusPillPhase(null)).toBeNull();
  });

  it('shows the live run from the public status, without the backend badge or the token note', async () => {
    render(
      <TokenGate
        onToken={() => undefined}
        error={null}
        readPublicStatus={read({
          kind: 'ok',
          status: { phase: 'live', runId: '7f3a0142', sealed: false },
        })}
      />,
    );
    expect(await screen.findByRole('status', { name: 'run live' })).toBeTruthy();
    expect(screen.getByText('run 7f3a·0142')).toBeTruthy();
    expect(document.body.textContent).not.toMatch(/Public run status|\/api\/v1\/run|run —/);
  });

  it('says the status is unavailable when the gateway refuses it', async () => {
    render(
      <TokenGate
        onToken={() => undefined}
        error={null}
        readPublicStatus={read({ kind: 'fatal' })}
      />,
    );
    expect(await screen.findByRole('status', { name: 'run status unavailable' })).toBeTruthy();
  });
});

describe('the login page at narrow widths', () => {
  it('the stats wrap under 1280 px and the page stacks under 1000 px', () => {
    const css = readFileSync(join(process.cwd(), 'src', 'ui', 'App.module.css'), 'utf8');
    expect(css).toMatch(
      /@media \(width < 1280px\) \{\s*\.gatePage \{[^}]*\}\s*\.stats \{\s*flex-wrap: wrap;/,
    );
    expect(css).toMatch(
      /@media \(width < 1000px\) \{\s*\.gatePage \{\s*grid-template-columns: minmax\(0, 1fr\);/,
    );
  });
});

describe('the theme follows across tabs', () => {
  it('a theme stored by another tab applies here; an unknown value or key is ignored', () => {
    const root = document.createElement('div');
    root.dataset['theme'] = 'dark';
    const stop = followThemeAcrossTabs(window, root);
    const fire = (key: string, newValue: string | null) => {
      window.dispatchEvent(new StorageEvent('storage', { key, newValue }));
    };
    fire('xynthex.theme', 'light');
    expect(root.dataset['theme']).toBe('light');
    fire('xynthex.theme', 'neon');
    fire('other', 'cvd');
    expect(root.dataset['theme']).toBe('light');
    stop();
    fire('xynthex.theme', 'cvd');
    expect(root.dataset['theme']).toBe('light');
  });
});

describe('the login status poll', () => {
  const live = (): Promise<StatusRead> =>
    Promise.resolve({ kind: 'ok', status: { phase: 'live', runId: 'r', sealed: false } });

  it('reads every 15 s, not every 2 s', async () => {
    vi.useFakeTimers();
    const read = vi.fn(live);
    const { unmount } = render(
      <TokenGate onToken={() => undefined} error={null} readPublicStatus={read} />,
    );
    await act(async () => {
      await vi.advanceTimersByTimeAsync(60_000);
    });
    expect(LOGIN_STATUS_MS).toBe(15_000);
    // At 0, 15, 30, 45 and 60 s.
    expect(read).toHaveBeenCalledTimes(5);
    unmount();
    vi.useRealTimers();
  });

  it('does not read while the tab is hidden, and reads once when it shows again', async () => {
    vi.useFakeTimers();
    let hidden = true;
    const had = Object.getOwnPropertyDescriptor(Document.prototype, 'hidden');
    Object.defineProperty(document, 'hidden', { configurable: true, get: () => hidden });
    try {
      const read = vi.fn(live);
      const { unmount } = render(
        <TokenGate onToken={() => undefined} error={null} readPublicStatus={read} />,
      );
      await act(async () => {
        await vi.advanceTimersByTimeAsync(60_000);
      });
      expect(read).not.toHaveBeenCalled();
      hidden = false;
      await act(async () => {
        document.dispatchEvent(new Event('visibilitychange'));
        await vi.advanceTimersByTimeAsync(0);
      });
      expect(read).toHaveBeenCalledTimes(1);
      expect(screen.queryByLabelText('run status unavailable')).toBeNull();
      // Hidden again: the last answer stays on the card, and nothing is read.
      hidden = true;
      await act(async () => {
        document.dispatchEvent(new Event('visibilitychange'));
        await vi.advanceTimersByTimeAsync(60_000);
      });
      expect(read).toHaveBeenCalledTimes(1);
      expect(screen.queryByLabelText('run status unavailable')).toBeNull();
      unmount();
    } finally {
      delete (document as { hidden?: boolean }).hidden;
      if (had) Object.defineProperty(Document.prototype, 'hidden', had);
      vi.useRealTimers();
    }
  });
});

describe('the login pill at the end of the countdown', () => {
  it('stays "ending…" after 0 while the status keeps a recomputed end just ahead (never 00:00 again)', async () => {
    vi.useFakeTimers();
    vi.setSystemTime(1_800_000_000_000);
    let phase: 'live' | 'ended' = 'live';
    let first = true;
    // The first answer ends the run in 3 s; every later one says "about now",
    // 700 ms ahead of this clock (a server a little ahead).
    const read = vi.fn((): Promise<StatusRead> => {
      const endWall = BigInt(Date.now() + (first ? 3_000 : 700)) * 1_000_000n;
      first = false;
      return Promise.resolve({ kind: 'ok', status: { phase, runId: 'r', sealed: false, endWall } });
    });
    const { unmount } = render(
      <TokenGate onToken={() => undefined} error={null} readPublicStatus={read} />,
    );
    const pill = () => screen.getByLabelText('wall time left in the run').textContent;
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1_000);
    });
    expect(pill()).toMatch(/^00:0[12]$/);
    for (let t = 0; t < 70; t += 1) {
      await act(async () => {
        await vi.advanceTimersByTimeAsync(1_000);
      });
      if (t >= 3) expect(pill()).toBe('ending…');
    }
    expect(read.mock.calls.length).toBeGreaterThan(3);
    phase = 'ended';
    await act(async () => {
      await vi.advanceTimersByTimeAsync(15_000);
    });
    expect(screen.getByLabelText('run sealing')).toBeTruthy();
    unmount();
    vi.useRealTimers();
  });

  it('shows "ending…" at 0 and reads the status once at once, then follows it', async () => {
    vi.useFakeTimers();
    vi.setSystemTime(1_800_000_000_000);
    // The run ends 10 s from now (wall ns).
    const endWall = BigInt(1_800_000_010_000) * 1_000_000n;
    let phase: 'live' | 'ended' = 'live';
    const read = vi.fn((): Promise<StatusRead> =>
      Promise.resolve({ kind: 'ok', status: { phase, runId: 'r', sealed: false, endWall } }),
    );
    const { unmount } = render(
      <TokenGate onToken={() => undefined} error={null} readPublicStatus={read} />,
    );
    await act(async () => {
      await vi.advanceTimersByTimeAsync(5_000);
    });
    expect(read).toHaveBeenCalledTimes(1);
    expect(screen.getByLabelText('wall time left in the run').textContent).toBe('00:05');
    await act(async () => {
      await vi.advanceTimersByTimeAsync(5_000);
    });
    expect(screen.getByLabelText('wall time left in the run').textContent).toBe('ending…');
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1_000);
    });
    expect(read).toHaveBeenCalledTimes(2);
    phase = 'ended';
    await act(async () => {
      await vi.advanceTimersByTimeAsync(15_000);
    });
    expect(read).toHaveBeenCalledTimes(3);
    expect(screen.getByLabelText('run sealing')).toBeTruthy();
    unmount();
    vi.useRealTimers();
  });

  // The live endWall is an estimate recomputed on every answer (now plus
  // the time left): at 0 every answer has a new one. The end read must not
  // follow each of them.
  for (const skewMs of [0, 3_000]) {
    it(`at 0 with a recomputed endWall (server ${String(skewMs / 1000)} s behind) reads at most 3 times in 30 s`, async () => {
      vi.useFakeTimers();
      vi.setSystemTime(1_800_000_000_000);
      const read = vi.fn(
        () =>
          new Promise<StatusRead>((done) => {
            setTimeout(() => {
              done({
                kind: 'ok',
                status: {
                  phase: 'live',
                  runId: 'r',
                  sealed: false,
                  endWall: BigInt(Date.now() - skewMs) * 1_000_000n,
                },
              });
            }, 50);
          }),
      );
      const { unmount } = render(
        <TokenGate onToken={() => undefined} error={null} readPublicStatus={read} />,
      );
      await act(async () => {
        await vi.advanceTimersByTimeAsync(30_000);
      });
      expect(read.mock.calls.length).toBeLessThanOrEqual(3);
      expect(screen.getByLabelText('wall time left in the run').textContent).toBe('ending…');
      unmount();
      vi.useRealTimers();
    });
  }
});

describe('the term structure chart', () => {
  it('fills its box (QA 55) and gives uPlot TERM_Y_SPACE between y labels', () => {
    const proto = HTMLCanvasElement.prototype;
    const original = Object.getOwnPropertyDescriptor(proto, 'getContext');
    proto.getContext = (() => ({})) as unknown as HTMLCanvasElement['getContext'];
    try {
      const net = new FakeNet();
      const market = new MarketClient({
        url: 'u',
        token: 't',
        socket: net.factory,
        timers: new FakeTimers(),
      });
      market.start();
      const s = net.last();
      s.open();
      s.emit(welcome);
      s.emit(
        definition(10, 'XYZ-20270326-1500-C', 'Option', 1, {
          expiry: EXPIRY,
          strike: '1500',
          putCall: 'Call',
        }),
      );
      plots.opts.length = 0;
      render(
        <TermStructure
          store={market.store}
          list={market.store.instrumentList()}
          expiries={[BigInt(EXPIRY)]}
          chosen={BigInt(EXPIRY)}
          now={null}
          marks={0}
        />,
      );
      const o = plots.opts.at(-1);
      // The plot fills its box: jsdom has no layout, so it starts at the least height.
      expect(o?.height).toBe(180);
      expect(screen.getByRole('img', { name: 'ATM IV by days to expiry' }).style.position).toBe(
        'absolute',
      );
      expect(o?.axes[1]?.space).toBe(TERM_Y_SPACE);
      // The rows scroll on a short screen and hold nothing to focus: they take the keys themselves.
      expect(screen.getByRole('group', { name: 'term structure rows' }).tabIndex).toBe(0);
      // The box: 165 px when there is room, down to 96 px on a short screen.
      const css = readFileSync(join(process.cwd(), 'src/ui/OptionsChain.module.css'), 'utf8');
      expect(css).toMatch(/\.term > \.termChart \{[^}]*flex: 0 1 165px;[^}]*min-height: 96px;/);
    } finally {
      if (original) Object.defineProperty(proto, 'getContext', original);
    }
  });
});

describe('the smile fills its panel', () => {
  it('height "fill": the plot takes its positioned host (72 px least) and the smile uses it', () => {
    const proto = HTMLCanvasElement.prototype;
    const original = Object.getOwnPropertyDescriptor(proto, 'getContext');
    proto.getContext = (() => ({})) as unknown as HTMLCanvasElement['getContext'];
    try {
      plots.opts.length = 0;
      render(
        <div style={{ position: 'relative', height: 400 }}>
          <XYChart
            label="smile"
            x={[1, 2]}
            series={[]}
            height="fill"
            xLabel={String}
            yLabel={String}
          />
        </div>,
      );
      const host = screen.getByRole('img', { name: 'smile' });
      expect(host.style.position).toBe('absolute');
      expect(host.style.inset).toBe('0px');
      // jsdom has no layout: the plot starts at the least height.
      expect(plots.opts.at(-1)?.height).toBe(180);
      const src = readFileSync(join(process.cwd(), 'src/ui/OptionsChain.tsx'), 'utf8');
      expect(src).not.toMatch(/height=\{180\}/);
      const css = readFileSync(join(process.cwd(), 'src/ui/OptionsChain.module.css'), 'utf8');
      expect(css).toMatch(/\.smileChart > \.chartHost \{[^}]*min-height: 72px/);
    } finally {
      if (original) Object.defineProperty(proto, 'getContext', original);
    }
  });
});

describe('the run pill\'s "ending…" latch', () => {
  const T0 = 1_800_000_000_000;
  const wall = (ms: number) => BigInt(T0 + ms) * 1_000_000n;
  const left = () => screen.queryByLabelText('wall time left in the run')?.textContent ?? null;
  const tick = (ms: number) => {
    act(() => {
      vi.advanceTimersByTime(ms);
    });
  };
  for (const runId of [null, 'aaa']) {
    it(`clears when the phase leaves live: a new live run (id ${String(runId)}) counts down`, () => {
      vi.useFakeTimers();
      vi.setSystemTime(T0);
      try {
        const { rerender } = render(
          <RunStatePill phase="live" runId={runId} endWall={wall(-1_000)} />,
        );
        tick(1_000);
        expect(left()).toBe('ending…');
        rerender(<RunStatePill phase="sealing" runId={runId} endWall={wall(-1_000)} />);
        expect(left()).toBeNull();
        rerender(<RunStatePill phase="starting" runId={runId} />);
        // The next run, with the same id (or none), ends 10 min from now.
        rerender(<RunStatePill phase="live" runId={runId} endWall={wall(10 * 60_000)} />);
        tick(1_000);
        expect(left()).toMatch(/^(09:5\d|10:00)$/);
      } finally {
        vi.useRealTimers();
      }
    });
  }
  it("stays through the estimate's jitter at the end; a real extension (over 5 s) counts again", () => {
    vi.useFakeTimers();
    vi.setSystemTime(T0);
    try {
      const { rerender } = render(<RunStatePill phase="live" runId="aaa" endWall={wall(-500)} />);
      tick(1_000);
      expect(left()).toBe('ending…');
      rerender(<RunStatePill phase="live" runId="aaa" endWall={wall(4_000)} />);
      tick(1_000);
      expect(left()).toBe('ending…');
      rerender(<RunStatePill phase="live" runId="aaa" endWall={wall(10 * 60_000)} />);
      tick(1_000);
      expect(left()).toMatch(/^(09:5\d|10:00)$/);
    } finally {
      vi.useRealTimers();
    }
  });
});
