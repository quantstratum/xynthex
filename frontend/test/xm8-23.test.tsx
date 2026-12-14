// @vitest-environment jsdom
// XM8-23: a print that fires no `beforeprint`, or fires `afterprint` while
// it still prints (a headless PDF), still prints in the light palette.
import { describe, expect, it, vi } from 'vitest';
import { installPrintTheme } from '../src/ui/theme';

/** A `matchMedia('print')` whose state the test sets. */
function printMedia() {
  const target = new EventTarget();
  const m = {
    matches: false,
    addEventListener: (t: string, l: EventListener) => {
      target.addEventListener(t, l);
    },
    removeEventListener: (t: string, l: EventListener) => {
      target.removeEventListener(t, l);
    },
    set(v: boolean) {
      m.matches = v;
      target.dispatchEvent(new Event('change'));
    },
  };
  return m;
}

describe('the print palette (XM8-23)', () => {
  it('follows the print media query, without beforeprint', () => {
    const root = document.createElement('div');
    root.dataset['theme'] = 'dark';
    const media = printMedia();
    const stop = installPrintTheme(window, root, media);
    media.set(true);
    expect(root.dataset['theme']).toBe('light');
    media.set(false);
    expect(root.dataset['theme']).toBe('dark');
    stop();
    media.set(true);
    expect(root.dataset['theme']).toBe('dark');
  });

  it('afterprint while the print media still matches keeps the light palette', () => {
    const root = document.createElement('div');
    root.dataset['theme'] = 'dark';
    const media = printMedia();
    const stop = installPrintTheme(window, root, media);
    media.set(true);
    window.dispatchEvent(new Event('beforeprint'));
    window.dispatchEvent(new Event('afterprint'));
    expect(root.dataset['theme']).toBe('light');
    media.set(false);
    expect(root.dataset['theme']).toBe('dark');
    stop();
  });

  it('starts light when it is installed while printing', () => {
    const root = document.createElement('div');
    root.dataset['theme'] = 'cvd';
    const media = printMedia();
    media.matches = true;
    const stop = installPrintTheme(window, root, media);
    expect(root.dataset['theme']).toBe('light');
    stop();
  });

  it('a deferred afterprint rechecks on the next frame: no change event needed', () => {
    const frames: FrameRequestCallback[] = [];
    vi.stubGlobal('requestAnimationFrame', (f: FrameRequestCallback) => frames.push(f));
    vi.stubGlobal('cancelAnimationFrame', () => undefined);
    try {
      const root = document.createElement('div');
      root.dataset['theme'] = 'dark';
      const media = printMedia();
      const stop = installPrintTheme(window, root, media);
      media.set(true);
      window.dispatchEvent(new Event('afterprint'));
      expect(root.dataset['theme']).toBe('light');
      expect(frames).toHaveLength(1);
      // Back on screen, but no change event reported it.
      media.matches = false;
      frames[0]?.(0);
      expect(root.dataset['theme']).toBe('dark');
      stop();
    } finally {
      vi.unstubAllGlobals();
    }
  });
});
