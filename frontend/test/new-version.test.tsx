// @vitest-environment jsdom
// A tab left open after a deploy: the served page's entry script or entry
// stylesheet differs from the one the tab runs, and a notice offers a
// Reload; never a reload by itself.
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  entryScript,
  entryStylesheet,
  NewVersionNotice,
  newVersion,
  releaseOf,
  VERSION_CHECK_MS,
  type VersionEnv,
} from '../src/ui/newVersion';
import ui from '../src/ui/ui.module.css';

const CSS = '/assets/index-CCCC.css';

const page = (entry: string, style: string = CSS) => `<!doctype html>
<html lang="en">
  <head>
    <meta charset="UTF-8" />
    <script type="module" crossorigin src="${entry}"></script>
    <link rel="modulepreload" crossorigin href="/assets/vendor-AAAA.js">
    <link rel="stylesheet" crossorigin href="${style}">
  </head>
  <body><div id="root"></div></body>
</html>`;

const OLD = '/assets/index-Bx1old.js';
const NEW = '/assets/index-Dk9new.js';

function env(
  running: string | null,
  served: () => Promise<string | null>,
  style: string | null = CSS,
): VersionEnv {
  return { running: () => (running === null ? null : { script: running, style }), served };
}

describe('entryScript', () => {
  it("reads the built page's module script", () => {
    expect(entryScript(page(OLD))).toBe(OLD);
  });

  it('skips classic scripts and reads single quotes', () => {
    const html = `<script src="/legacy.js"></script><script src='/assets/index-X.js' type='module'></script>`;
    expect(entryScript(html)).toBe('/assets/index-X.js');
  });

  it('is null for a page without one', () => {
    expect(entryScript('<html><body>502 Bad Gateway</body></html>')).toBeNull();
    expect(entryScript('')).toBeNull();
  });
});

describe('entryStylesheet', () => {
  it("reads the built page's index stylesheet, not another one", () => {
    expect(entryStylesheet(page(OLD))).toBe(CSS);
    const html = `<link rel="stylesheet" href="/fonts.css"><link href='/x/assets/index-Q1.css' rel='stylesheet'>`;
    expect(entryStylesheet(html)).toBe('/x/assets/index-Q1.css');
  });

  it('skips preloads and is null for a page without one', () => {
    expect(entryStylesheet('<link rel="preload" href="/assets/index-Q1.css">')).toBeNull();
    expect(entryStylesheet('<html><body>502 Bad Gateway</body></html>')).toBeNull();
  });

  it('is part of the release a page names', () => {
    expect(releaseOf(page(OLD))).toEqual({ script: OLD, style: CSS });
    expect(releaseOf('<link rel="stylesheet" href="/assets/index-Q1.css">')).toBeNull();
  });
});

describe('newVersion', () => {
  it('is the served release when its entry differs from the running one', async () => {
    await expect(newVersion(env(OLD, () => Promise.resolve(page(NEW))))).resolves.toBe(
      `${NEW} ${CSS}`,
    );
  });

  it('is the served release when only its stylesheet differs (a CSS only deploy)', async () => {
    const css = '/assets/index-DDDD.css';
    await expect(newVersion(env(OLD, () => Promise.resolve(page(OLD, css))))).resolves.toBe(
      `${OLD} ${css}`,
    );
  });

  it('does not compare stylesheets when either page has none', async () => {
    const bare = page(OLD).replace(/<link rel="stylesheet"[^>]*>/, '');
    await expect(newVersion(env(OLD, () => Promise.resolve(bare)))).resolves.toBeNull();
    await expect(
      newVersion(env(OLD, () => Promise.resolve(page(OLD, '/assets/index-DDDD.css')), null)),
    ).resolves.toBeNull();
  });

  it('is null for the same release', async () => {
    await expect(newVersion(env(OLD, () => Promise.resolve(page(OLD))))).resolves.toBeNull();
  });

  it('is null on any doubt: a failed read, an error page, an unknown running entry', async () => {
    await expect(
      newVersion(env(OLD, () => Promise.reject(new Error('offline')))),
    ).resolves.toBeNull();
    await expect(newVersion(env(OLD, () => Promise.resolve(null)))).resolves.toBeNull();
    await expect(newVersion(env(OLD, () => Promise.resolve('<h1>502</h1>')))).resolves.toBeNull();
    const served = vi.fn(() => Promise.resolve(page(NEW)));
    await expect(newVersion(env(null, served))).resolves.toBeNull();
    expect(served).not.toHaveBeenCalled();
  });
});

describe('the new version notice', () => {
  let hidden = false;
  beforeEach(() => {
    vi.useFakeTimers();
    hidden = false;
    vi.spyOn(document, 'visibilityState', 'get').mockImplementation(() =>
      hidden ? 'hidden' : 'visible',
    );
  });
  afterEach(() => {
    cleanup();
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  const tick = async (ms: number) => {
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ms);
    });
  };

  it('shows after a check finds a new release, and reloads only on the button', async () => {
    let entry = OLD;
    const served = vi.fn(() => Promise.resolve(page(entry)));
    const onReload = vi.fn();
    render(<NewVersionNotice env={env(OLD, served)} onReload={onReload} />);
    await tick(VERSION_CHECK_MS);
    expect(served).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole('status')).toBeNull();
    entry = NEW;
    await tick(VERSION_CHECK_MS);
    expect(screen.getByRole('status').textContent).toContain('A new version is available');
    // Never by itself, however long the tab stays.
    await tick(VERSION_CHECK_MS * 10);
    expect(onReload).not.toHaveBeenCalled();
    // QA N79: the app's primary button, whose text is readable on its fill.
    expect(screen.getByRole('button', { name: 'Reload' }).className).toContain(ui.button);
    fireEvent.click(screen.getByRole('button', { name: 'Reload' }));
    expect(onReload).toHaveBeenCalledTimes(1);
  });

  it('does not read the page while the tab is hidden, and checks when it is shown', async () => {
    const served = vi.fn(() => Promise.resolve(page(NEW)));
    render(<NewVersionNotice env={env(OLD, served)} onReload={vi.fn()} />);
    hidden = true;
    await tick(VERSION_CHECK_MS * 3);
    expect(served).not.toHaveBeenCalled();
    hidden = false;
    await act(async () => {
      document.dispatchEvent(new Event('visibilitychange'));
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(served).toHaveBeenCalledTimes(1);
    expect(screen.getByRole('status')).toBeTruthy();
  });

  it('dismissed, comes back only for a later release', async () => {
    let entry = NEW;
    const served = vi.fn(() => Promise.resolve(page(entry)));
    render(<NewVersionNotice env={env(OLD, served)} onReload={vi.fn()} />);
    await tick(VERSION_CHECK_MS);
    fireEvent.click(screen.getByRole('button', { name: 'Dismiss' }));
    expect(screen.queryByRole('status')).toBeNull();
    await tick(VERSION_CHECK_MS);
    expect(screen.queryByRole('status')).toBeNull();
    entry = '/assets/index-Zz3later.js';
    await tick(VERSION_CHECK_MS);
    expect(screen.getByRole('status')).toBeTruthy();
  });

  it('shows for a deploy that changes only the stylesheet', async () => {
    let style = CSS;
    const served = vi.fn(() => Promise.resolve(page(OLD, style)));
    render(<NewVersionNotice env={env(OLD, served)} onReload={vi.fn()} />);
    await tick(VERSION_CHECK_MS);
    expect(screen.queryByRole('status')).toBeNull();
    style = '/assets/index-DDDD.css';
    await tick(VERSION_CHECK_MS);
    expect(screen.getByRole('status').textContent).toContain('A new version is available');
    fireEvent.click(screen.getByRole('button', { name: 'Dismiss' }));
    await tick(VERSION_CHECK_MS);
    expect(screen.queryByRole('status')).toBeNull();
    style = '/assets/index-EEEE.css';
    await tick(VERSION_CHECK_MS);
    expect(screen.getByRole('status')).toBeTruthy();
  });

  it('one check at a time', async () => {
    const served = vi.fn(() => new Promise<string | null>(() => undefined));
    render(<NewVersionNotice env={env(OLD, served)} onReload={vi.fn()} />);
    await tick(VERSION_CHECK_MS * 3);
    expect(served).toHaveBeenCalledTimes(1);
  });
});
