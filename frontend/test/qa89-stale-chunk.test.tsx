// @vitest-environment jsdom
// QA 89: a tab from before a deploy asks for chunks that are gone; it
// reloads once, and a second failure shows a Reload screen, never a blank page.
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  CHUNK_RELOAD_KEY,
  CHUNK_RELOAD_WINDOW_MS,
  importOrReload,
  StaleBuildBoundary,
  type ReloadEnv,
} from '../src/ui/staleBuild';

afterEach(cleanup);

function env(now: number, kept: Record<string, string> = {}) {
  const store = new Map(Object.entries(kept));
  const reload = vi.fn();
  const e: ReloadEnv = {
    storage: {
      getItem: (k) => store.get(k) ?? null,
      setItem: (k, v) => {
        store.set(k, v);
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
