// @vitest-environment jsdom
// A temporary account found no token to sign in to it again: the Profile
// tab makes one ("Sign in again later"), and logging out, which deletes
// the account, asks first.
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { useState } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { ApiKeyInfo, AuthUser } from '../src/client/auth';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import {
  AccountModal,
  SIGN_IN_HELP,
  SIGN_IN_LABEL,
  SIGN_IN_TTL_DAYS,
  signInText,
  utcText,
} from '../src/ui/AccountModal';
import { GUEST_LOGOUT_DETAIL, TopBar } from '../src/ui/Shell';
import { FakeNet, FakeTimers } from './fake';

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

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

const google: AuthUser = {
  ...guest,
  kind: 'google',
  email: 'someone@example.test',
  displayName: 'Someone',
  expiresAt: null,
};

// The guest's end: the service caps the key there (and says `capped`).
const END = 1_797_328_800;

/** A fake auth service: the keys it holds and every request it got. */
function fakeAuth({ refuse = false } = {}) {
  let keys: ApiKeyInfo[] = [];
  const calls: { method: string; url: string; body: unknown }[] = [];
  const json = (body: unknown, status = 200) =>
    Promise.resolve(new Response(JSON.stringify(body), { status }));
  vi.stubGlobal(
    'fetch',
    vi.fn((url: string, init?: RequestInit) => {
      const method = init?.method ?? 'GET';
      const body: unknown = typeof init?.body === 'string' ? JSON.parse(init.body) : null;
      calls.push({ method, url, body });
      if (url === '/auth/api-keys' && method === 'GET') return json({ keys });
      if (url === '/auth/api-keys' && method === 'POST') {
        if (refuse) return json({ error: 'rate limited' }, 429);
        const asked = body as { label: string; scopes: ApiKeyInfo['scopes'] };
        const k: ApiKeyInfo = {
          id: `k${String(keys.length + 1)}`,
          label: asked.label,
          prefix: 'eyJzdWIiOiJm',
          suffix: 'Zq7f',
          role: 'retail',
          scopes: asked.scopes,
          expires_at: END,
          created_at: END - 3600,
        };
        keys = [k, ...keys];
        return json(
          {
            key: k,
            token: `eyJzdWIiOiJm.SIG-${String(keys.length)}-Zq7f`,
            senderCompId: 'ACC100006',
            capped: true,
          },
          201,
        );
      }
      return json({ error: 'unexpected' }, 404);
    }),
  );
  return { calls };
}

function Harness({ initial }: { initial: AuthUser }) {
  const [user, setUser] = useState(initial);
  return (
    <AccountModal user={user} authConfig={null} onUserChange={setUser} onClose={() => undefined} />
  );
}

describe('Sign in again later: a temporary account makes its sign-in token', () => {
  it('a guest sees the section and its help; a Google account does not', () => {
    fakeAuth();
    const first = render(<Harness initial={guest} />);
    const section = screen.getByRole('region', { name: 'Sign in again later' });
    expect(within(section).getByText(SIGN_IN_HELP)).toBeTruthy();
    expect(within(section).getByRole('button', { name: 'Create API key' })).toBeTruthy();
    first.unmount();
    render(<Harness initial={google} />);
    expect(screen.queryByRole('region', { name: 'Sign in again later' })).toBeNull();
    expect(screen.queryByRole('button', { name: 'Create API key' })).toBeNull();
  });

  it('creates a trade key up to the guest end and shows its token once, with how to use it', async () => {
    const { calls } = fakeAuth();
    render(<Harness initial={guest} />);
    const create = screen.getByRole('button', { name: 'Create API key' });
    create.focus();
    fireEvent.click(create);
    const box = await screen.findByRole('region', { name: 'API key to sign in' });
    // The focus goes to the new key, not to the page (QA N112).
    await waitFor(() => {
      expect(document.activeElement).toBe(within(box).getByRole('button', { name: 'Copy key' }));
    });
    // The web login needs the trade scope only; the life asked is the
    // longest a guest lasts idle, which the service caps at its end.
    expect(calls.filter((c) => c.method === 'POST')).toEqual([
      {
        method: 'POST',
        url: '/auth/api-keys',
        body: {
          label: SIGN_IN_LABEL,
          role: 'retail',
          scopes: ['trade'],
          ttl_days: SIGN_IN_TTL_DAYS,
        },
      },
    ]);
    expect(within(box).getByText('eyJzdWIiOiJm.SIG-1-Zq7f')).toBeTruthy();
    expect(within(box).getByText('Shown once')).toBeTruthy();
    expect(within(box).getByRole('button', { name: 'Copy key' })).toBeTruthy();
    const text = within(box).getByText(signInText(END));
    expect(text.textContent).toContain("login page's API key field");
    expect(text.textContent).toContain(utcText(END));
    expect(text.textContent).toContain('close the tab instead of logging out');
    // The key is in the API Keys list: its tab counts it.
    await waitFor(() => {
      expect(screen.getByRole('tab', { name: /^API Keys/ }).textContent).toBe('API Keys 1');
    });
    expect(screen.getByRole('button', { name: 'Create another API key' })).toBeTruthy();
  });

  it('a refusal is said as an error and shows no token', async () => {
    fakeAuth({ refuse: true });
    render(<Harness initial={guest} />);
    fireEvent.click(screen.getByRole('button', { name: 'Create API key' }));
    expect((await screen.findByRole('alert')).textContent).toContain('Too many requests');
    expect(screen.queryByRole('region', { name: 'API key to sign in' })).toBeNull();
  });

  it('a market maker guest gets a market maker token', async () => {
    const { calls } = fakeAuth();
    render(<Harness initial={{ ...guest, role: 'market_maker' }} />);
    fireEvent.click(screen.getByRole('button', { name: 'Create API key' }));
    await screen.findByRole('region', { name: 'API key to sign in' });
    expect(calls.find((c) => c.method === 'POST')?.body).toMatchObject({ role: 'market_maker' });
  });
});

function topBar(guestAccount: boolean) {
  const net = new FakeNet();
  const options = { url: 'u', token: 't', socket: net.factory, timers: new FakeTimers() };
  const market = new MarketClient(options);
  const orders = new OrdersClient(options);
  market.start();
  orders.start();
  const os = net.last();
  os.open();
  os.emit({
    type: 'welcome',
    protocol: 1,
    feed: 1,
    heartbeatMs: 1000,
    account: 7,
    runId: 'r',
    cashDecimals: 6,
    xyzQuantum: '0.001',
  });
  const onLogout = vi.fn();
  render(
    <TopBar
      market={market}
      orders={orders}
      selected={null}
      onSelect={() => undefined}
      phase="live"
      onLogout={onLogout}
      guest={guestAccount}
    />,
  );
  fireEvent.click(screen.getByText('Acct 7'));
  const name = guestAccount ? 'Log out and delete account' : 'Log out or change token';
  return { onLogout, item: screen.getByRole('menuitem', { name }) };
}

describe('a temporary account asks before logging out deletes it', () => {
  it('the logout asks first; Keep keeps the account and gives the focus back', () => {
    const { onLogout, item } = topBar(true);
    fireEvent.click(item);
    expect(onLogout).not.toHaveBeenCalled();
    const confirm = screen.getByRole('alertdialog', {
      name: 'Log out and delete the temporary account',
    });
    expect(within(confirm).getByText('Delete this temporary account?')).toBeTruthy();
    // A menu holds its items only (QA N69).
    expect(confirm.closest('[role="menu"]')).toBeNull();
    // It says what the log out does: the general note would say it twice.
    expect(screen.queryByText(/Logging out closes both connections/)).toBeNull();
    expect(within(confirm).getByText(GUEST_LOGOUT_DETAIL)).toBeTruthy();
    // QA batch 34: closing the tab keeps the guest signed in by its cookie
    // (renewed with each gateway token, 24 hours), and the text says so.
    expect(GUEST_LOGOUT_DETAIL).toContain('close the tab instead');
    expect(GUEST_LOGOUT_DETAIL).toContain('within 24 hours');
    const keep = within(confirm).getByRole('button', { name: 'Keep' });
    // The safe answer has the focus: Enter keeps.
    expect(document.activeElement).toBe(keep);
    fireEvent.click(keep);
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(onLogout).not.toHaveBeenCalled();
    // The menu stays open, the focus back on the item.
    expect(screen.getByRole('menu', { name: 'account' })).toBeTruthy();
    expect(document.activeElement).toBe(item);
  });

  it('Escape answers the confirm only; Log out and delete logs out', () => {
    const { onLogout, item } = topBar(true);
    fireEvent.click(item);
    fireEvent.keyDown(screen.getByRole('button', { name: 'Keep' }), { key: 'Escape' });
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(screen.getByRole('menu', { name: 'account' })).toBeTruthy();
    expect(onLogout).not.toHaveBeenCalled();
    fireEvent.click(item);
    fireEvent.click(screen.getByRole('button', { name: 'Log out and delete' }));
    expect(onLogout).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole('menu', { name: 'account' })).toBeNull();
  });

  it('another account logs out at once, with no confirm', () => {
    const { onLogout, item } = topBar(false);
    fireEvent.click(item);
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(onLogout).toHaveBeenCalledTimes(1);
  });
});
