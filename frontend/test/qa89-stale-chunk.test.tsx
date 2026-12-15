// @vitest-environment jsdom
// QA 89: a tab from before a deploy asks for chunks that are gone; it
// reloads once, and a second failure shows a Reload screen, never a blank page.
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { MarketClient } from '../src/client/market';
import { DEPTH_VIEW, OrderBook } from '../src/ui/OrderBook';
import {
  CHUNK_RELOAD_KEY,
  CHUNK_RELOAD_WINDOW_MS,
  CHUNK_VIEW_KEY,
  importOrReload,
  StaleBuildBoundary,
  takeReloadView,
  type ReloadEnv,
} from '../src/ui/staleBuild';
import { definition, FakeNet, FakeTimers } from './fake';

afterEach(() => {
  cleanup();
  sessionStorage.clear();
});

function env(now: number, kept: Record<string, string> = {}) {
  const store = new Map(Object.entries(kept));
  const reload = vi.fn();
  const e: ReloadEnv = {
    storage: {
      getItem: (k) => store.get(k) ?? null,
      setItem: (k, v) => {
        store.set(k, v);
      },
      removeItem: (k) => {
        store.delete(k);
      },
    },
    reload,
    now: () => now,
  };
  return { e, store, reload };
}

const gone = () => Promise.reject(new TypeError('Failed to fetch dynamically imported module'));

describe('a lazy import after a deploy', () => {
  it('passes a chunk that loads through, with no reload', async () => {
    const { e, reload } = env(1_000);
    await expect(importOrReload(() => Promise.resolve(7), e)).resolves.toBe(7);
    expect(reload).not.toHaveBeenCalled();
  });

  it('reloads the page once when the chunk is gone, and marks it', async () => {
    const { e, store, reload } = env(5_000);
    const pending = importOrReload(gone, e);
    await Promise.resolve();
    await Promise.resolve();
    expect(reload).toHaveBeenCalledTimes(1);
    expect(store.get(CHUNK_RELOAD_KEY)).toBe('5000');
    // The page is going away: the import never settles.
    const settled = await Promise.race([pending.then(() => 'settled'), Promise.resolve('waiting')]);
    expect(settled).toBe('waiting');
  });

  it('does not reload again within a minute: the error is thrown', async () => {
    const { e, reload } = env(10_000, { [CHUNK_RELOAD_KEY]: '5000' });
    await expect(importOrReload(gone, e)).rejects.toThrow('dynamically imported module');
    expect(reload).not.toHaveBeenCalled();
  });

  it('reloads again after the minute (a later deploy)', async () => {
    const { e, reload } = env(5_000 + CHUNK_RELOAD_WINDOW_MS + 1, { [CHUNK_RELOAD_KEY]: '5000' });
    void importOrReload(gone, e);
    await Promise.resolve();
    await Promise.resolve();
    expect(reload).toHaveBeenCalledTimes(1);
  });

  it('never reloads without storage (no loop)', async () => {
    const reload = vi.fn();
    await expect(importOrReload(gone, { storage: null, reload, now: () => 1 })).rejects.toThrow();
    expect(reload).not.toHaveBeenCalled();
  });
});

describe('the view that asked for the chunk (QA 30a)', () => {
  it('is kept across the reload and restored once', async () => {
    const { e, store, reload } = env(5_000);
    void importOrReload(gone, e, DEPTH_VIEW);
    await Promise.resolve();
    await Promise.resolve();
    expect(reload).toHaveBeenCalledTimes(1);
    expect(store.get(CHUNK_VIEW_KEY)).toBe(DEPTH_VIEW);
    // The reloaded page: a moment later, the same tab's storage.
    const after = { ...e, now: () => 6_000 };
    expect(takeReloadView('chart:other', after)).toBe(false);
    expect(takeReloadView(DEPTH_VIEW, after)).toBe(true);
    expect(store.has(CHUNK_VIEW_KEY)).toBe(false);
    expect(takeReloadView(DEPTH_VIEW, after)).toBe(false);
  });

  it('is not marked when the chunk loads, nor when no reload is made', async () => {
    const ok = env(1_000);
    await importOrReload(() => Promise.resolve(1), ok.e, DEPTH_VIEW);
    expect(ok.store.has(CHUNK_VIEW_KEY)).toBe(false);
    const again = env(10_000, { [CHUNK_RELOAD_KEY]: '5000' });
    await expect(importOrReload(gone, again.e, DEPTH_VIEW)).rejects.toThrow();
    expect(again.store.has(CHUNK_VIEW_KEY)).toBe(false);
  });

  it('is not restored after the reload window, and the mark is cleared', () => {
    const { e, store } = env(5_000 + CHUNK_RELOAD_WINDOW_MS + 1, {
      [CHUNK_RELOAD_KEY]: '5000',
      [CHUNK_VIEW_KEY]: DEPTH_VIEW,
    });
    expect(takeReloadView(DEPTH_VIEW, e)).toBe(false);
    expect(store.has(CHUNK_VIEW_KEY)).toBe(false);
  });

  it('the order book comes back on its Depth tab, then on Book', () => {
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
    s.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
    sessionStorage.setItem(CHUNK_RELOAD_KEY, String(Date.now()));
    sessionStorage.setItem(CHUNK_VIEW_KEY, DEPTH_VIEW);
    const first = render(<OrderBook store={market.store} id={42} />);
    expect(screen.getByRole('tab', { name: 'Depth' }).getAttribute('aria-selected')).toBe('true');
    expect(sessionStorage.getItem(CHUNK_VIEW_KEY)).toBeNull();
    first.unmount();
    render(<OrderBook store={market.store} id={42} />);
    expect(screen.getByRole('tab', { name: 'Book' }).getAttribute('aria-selected')).toBe('true');
  });
});

describe('the stale build screen', () => {
  function Broken(): never {
    throw new TypeError('Failed to fetch dynamically imported module');
  }

  it('shows a Reload button instead of a blank page', () => {
    vi.spyOn(console, 'error').mockImplementation(() => undefined);
    const onReload = vi.fn();
    render(
      <StaleBuildBoundary onReload={onReload}>
        <Broken />
      </StaleBuildBoundary>,
    );
    expect(screen.getByRole('alert').textContent).toContain('Xynthex was updated');
    fireEvent.click(screen.getByRole('button', { name: 'Reload' }));
    expect(onReload).toHaveBeenCalledTimes(1);
  });

  it('renders its children when nothing failed', () => {
    render(
      <StaleBuildBoundary>
        <p>trading</p>
      </StaleBuildBoundary>,
    );
    expect(screen.getByText('trading')).toBeTruthy();
  });
});
