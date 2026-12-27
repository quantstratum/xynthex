// @vitest-environment jsdom
// QA N136 to N139: a low window stacks Trade, the instrument list keeps its
// active row in view, and the login stays until the screen has loaded.
import { act, cleanup, render, renderHook, screen } from '@testing-library/react';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { usePhone } from '../src/ui/hooks';
import { scrollToShow } from '../src/ui/Navigator';
import { SLOW_SIGN_IN_MS, TokenGate } from '../src/ui/TokenGate';

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const css = (f: string) => readFileSync(join(process.cwd(), 'src/ui', f), 'utf8');

describe('N136: a window under 640 px high stacks Trade at any width', () => {
  it('asks for a narrow window or a low one', () => {
    const asked: string[] = [];
    vi.stubGlobal('matchMedia', (q: string) => {
      asked.push(q);
      return { matches: true, addEventListener: () => 0, removeEventListener: () => 0 };
    });
    expect(renderHook(() => usePhone()).result.current).toBe(true);
    expect(asked).toContain('(width < 760px), (height < 640px)');
  });

  it('lets the page scroll on Trade only', () => {
    const c = css('App.module.css');
    const low = c.slice(c.indexOf('@media screen and (width >= 760px) and (height < 640px)'));
    expect(low).toMatch(/\.app:has\(\.tradeMain\) \{\s*height: auto;/);
  });
});

describe('N137: the active row of the instrument list stays in view', () => {
  // A 480 px list, the search 44 px high over it, rows of 28 px.
  it('leaves a row in view alone', () => {
    expect(scrollToShow(100, 480, 44, 300, 28)).toBe(100);
  });
  it('brings a row under the edge up to it', () => {
    expect(scrollToShow(0, 480, 44, 470, 28)).toBe(18);
  });
  it('brings a row over the top out from under the search', () => {
    expect(scrollToShow(300, 480, 44, 320, 28)).toBe(276);
    expect(scrollToShow(20, 480, 44, 30, 28)).toBe(0);
  });
});

describe('N138: the instrument list ends inside a low window', () => {
  it('is never taller than the window under the top bar', () => {
    expect(css('App.module.css')).toMatch(/height: min\(480px, calc\(100dvh - 58px\)\);/);
  });
});

describe('N139: a sign in that works says so', () => {
  const gate = (busy: boolean) => (
    <TokenGate
      onToken={() => undefined}
      error={null}
      readPublicStatus={() => new Promise(() => undefined)}
      authConfig={{
        guestEnabled: true,
        googleEnabled: true,
        apiOrigin: '',
        fixEndpoint: '',
        sbeOeEndpoint: '',
        sbeMdEndpoint: '',
      }}
      onGuestLogin={() => undefined}
      authBusy={busy}
    />
  );
  it('marks the button busy, holds the others, and after 8 s says it goes on', () => {
    vi.useFakeTimers();
    const { rerender } = render(gate(true));
    const button = screen.getByRole<HTMLButtonElement>('button', { name: 'Creating account…' });
    expect(button.getAttribute('aria-busy')).toBe('true');
    // Shut, and still holding the focus (QA N143).
    expect(button.getAttribute('aria-disabled')).toBe('true');
    expect(button.disabled).toBe(false);
    for (const name of ['Continue with Google', 'Paste', 'Connect'])
      expect(screen.getByRole<HTMLButtonElement>('button', { name }).disabled).toBe(true);
    expect(screen.getByLabelText<HTMLInputElement>('API key').disabled).toBe(true);
    expect(screen.queryByText('Still connecting to the venue…')).toBeNull();
    act(() => {
      vi.advanceTimersByTime(SLOW_SIGN_IN_MS);
    });
    expect(screen.getByText('Still connecting to the venue…')).toBeTruthy();
    rerender(gate(false));
    expect(screen.queryByText('Still connecting to the venue…')).toBeNull();
    expect(screen.getByRole('button', { name: /Continue with Temporary/ })).toBeTruthy();
    expect(screen.getByRole('link', { name: 'Continue with Google' })).toBeTruthy();
  });
});

describe('N143: the focus follows the login card', () => {
  const gate = (over: Partial<Parameters<typeof TokenGate>[0]>) => (
    <TokenGate
      onToken={() => undefined}
      error={null}
      readPublicStatus={() => new Promise(() => undefined)}
      authConfig={{
        guestEnabled: true,
        googleEnabled: true,
        apiOrigin: '',
        fixEndpoint: '',
        sbeOeEndpoint: '',
        sbeMdEndpoint: '',
      }}
      onGuestLogin={() => undefined}
      {...over}
    />
  );
  it('to the connecting card, and back to the way in after a Cancel', () => {
    const { rerender } = render(gate({}));
    expect(document.activeElement).toBe(document.body);
    screen.getByRole('button', { name: /Continue with Temporary/ }).focus();
    rerender(gate({ authBusy: true }));
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Creating account…' }));
    rerender(gate({ connecting: true }));
    expect(document.activeElement).toBe(screen.getByRole('region', { name: 'connecting' }));
    rerender(gate({ resume: { label: 'Resume it', onResume: () => undefined } }));
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Resume it' }));
  });
  it('to the way back in on a new card after a Cancel while the screen loads (QA N144)', () => {
    render(gate({ resume: { label: 'Resume it', onResume: () => undefined } }));
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Resume it' }));
  });

  it('not when a reload finds an account to resume: nobody pressed anything', () => {
    const view = render(gate({}));
    view.rerender(gate({ resume: { label: 'Resume it', onResume: () => undefined } }));
    expect(document.activeElement).toBe(document.body);
  });
});
