// @vitest-environment jsdom
// Cancel on the connecting card called the logout: for a temporary
// account that deleted it, with no confirm. Cancel now stops connecting
// only; the cookie session stays and the login resumes it.
import { cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { AuthUser } from '../src/client/auth';
import { resumeLabel, Root } from '../src/main';

const guest: AuthUser = {
  id: 'u1',
  accountId: 100006,
  senderCompId: 'ACC100006',
  kind: 'guest',
  email: null,
  displayName: null,
  role: 'retail',
  cancelOnDisconnect: true,
  isAdmin: false,
  expiresAt: 1_797_328_800,
};

/** A socket that never opens: the page stays on the connecting card. */
class SilentSocket {
  onopen: (() => void) | null = null;
  onmessage: ((e: MessageEvent) => void) | null = null;
  onclose: (() => void) | null = null;
  send(): void {
    // Never sent anywhere.
  }
  close(): void {
    // Nothing open.
  }
}

let calls: { method: string; url: string }[] = [];

beforeEach(() => {
  calls = [];
  vi.stubGlobal('WebSocket', SilentSocket);
  vi.stubGlobal(
    'fetch',
    vi.fn((url: string, init?: RequestInit) => {
      const method = init?.method ?? 'GET';
      calls.push({ method, url });
      const json = (body: unknown, status = 200) =>
        Promise.resolve(new Response(JSON.stringify(body), { status }));
      if (url === '/auth/config')
        return json({
          googleEnabled: false,
          guestEnabled: true,
          apiOrigin: '',
          fixEndpoint: '',
          sbeOeEndpoint: '',
          sbeMdEndpoint: '',
        });
      if (url === '/auth/me') return json(guest);
      if (url === '/auth/gateway-token')
        return json({
          token: 'gw-token',
          accountId: guest.accountId,
          senderCompId: guest.senderCompId,
          expiresAt: Math.floor(Date.now() / 1000) + 900,
        });
      if (url === '/auth/logout') return json({ ok: true });
      return json({ error: 'not here' }, 404);
    }),
  );
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const connecting = () => screen.findByRole('region', { name: 'connecting' });

describe("Cancel on the connecting card keeps a guest's account", () => {
  it('stops connecting without logging out, and the login resumes the cookie session', async () => {
    render(<Root />);
    const card = await connecting();
    fireEvent.click(within(card).getByRole('button', { name: 'Cancel' }));
    // Back on the login, the guest kept: no logout was sent.
    const resume = await screen.findByRole('button', { name: resumeLabel(guest) });
    expect(resume.textContent).toBe('Resume temporary account 100006');
    expect(calls.some((c) => c.url === '/auth/logout')).toBe(false);
    const mints = calls.filter((c) => c.url === '/auth/gateway-token').length;
    // Resume: a new gateway token from the same cookie, connecting again.
    fireEvent.click(resume);
    await connecting();
    expect(calls.filter((c) => c.url === '/auth/gateway-token').length).toBe(mints + 1);
    expect(calls.some((c) => c.url === '/auth/guest')).toBe(false);
    expect(calls.some((c) => c.url === '/auth/logout')).toBe(false);
    expect(screen.queryByRole('button', { name: resumeLabel(guest) })).toBeNull();
  });

  it('a Google session resumes under its email', () => {
    expect(resumeLabel({ ...guest, kind: 'google', email: 'someone@example.test' })).toBe(
      'Continue as someone@example.test',
    );
  });
});
