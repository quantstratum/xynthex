// @vitest-environment jsdom
// QA batch 3: the Account & API keys modal (6b, 15 to 18, 28), as the
// "Account" design draws it.
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { useState } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ApiKeyInfo, AuthUser } from '../src/client/auth';
import { OrdersClient } from '../src/client/orders';
import {
  AccountModal,
  DEPOSIT_HELP,
  PROFILE_HELP,
  relativeText,
  SCOPE_HELP,
  toggleScope,
} from '../src/ui/AccountModal';
import ui from '../src/ui/ui.module.css';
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
  expiresAt: null,
};

// 2026-12-14 10:00:00 UTC; "now" is two hours later.
const CREATED = 1_797_242_400;
const NOW = CREATED + 7200;
const key = (
  id: string,
  label: string,
  suffix: string,
  role: ApiKeyInfo['role'],
  scopes: ApiKeyInfo['scopes'] = ['trade'],
): ApiKeyInfo => ({
  id,
  label,
  // The start of every key of an account is the same (the encoded claims).
  prefix: 'eyJzdWIiOiJm',
  suffix,
  role,
  scopes,
  expires_at: CREATED + 86_400,
  created_at: CREATED,
});

/** A fake auth service: the keys it holds and every request it got. */
function fakeAuth(initial: ApiKeyInfo[] = []) {
  let keys = [...initial];
  let minted = 0;
  const calls: { method: string; url: string; body: unknown }[] = [];
  let release: (() => void) | null = null;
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
        minted += 1;
        const asked = body as { label: string; scopes?: ApiKeyInfo['scopes'] };
        const k = key(`new${String(minted)}`, asked.label, 'Zq7f', 'retail', asked.scopes);
        keys = [k, ...keys];
        return json(
          { key: k, token: `eyJzdWIiOiJm.SIG-${String(minted)}-Zq7f`, senderCompId: 'ACC100006' },
          201,
        );
      }
      if (url.startsWith('/auth/api-keys/') && method === 'DELETE') {
        const id = decodeURIComponent(url.slice('/auth/api-keys/'.length));
        keys = keys.filter((k) => k.id !== id);
        return json({ revoked: true });
      }
      if (url === '/auth/deposit') return json({ accepted: true });
      if (url === '/auth/account' && method === 'PATCH') {
        const role = (body as { role: AuthUser['role'] }).role;
        // Held until the test releases it: the control is checked mid-request.
        return new Promise<Response>((resolve) => {
          release = () => {
            resolve(new Response(JSON.stringify({ ...guest, role }), { status: 200 }));
          };
        });
      }
      return json({ error: 'unexpected' }, 404);
    }),
  );
  return {
    calls,
    release: () => {
      release?.();
    },
  };
}

/** The modal with the app's user state around it, as App holds it. */
function Harness({
  onClose = () => undefined,
  orders = null,
}: {
  onClose?: () => void;
  orders?: OrdersClient | null;
}) {
  const [user, setUser] = useState(guest);
  return (
    <AccountModal
      user={user}
      authConfig={null}
      orders={orders}
      onUserChange={setUser}
      onClose={onClose}
    />
  );
}

const keysTab = async () => {
  fireEvent.click(screen.getByRole('tab', { name: /^API Keys/ }));
  await waitFor(() => {
    expect(screen.getByRole('tab', { name: /^API Keys/ }).getAttribute('aria-selected')).toBe(
      'true',
    );
  });
};

beforeEach(() => {
  vi.spyOn(Date, 'now').mockReturnValue(NOW * 1000);
});

describe('6b: the modal reads as a panel with a clear task', () => {
  it('a header with the account, its kind and SenderCompID, and an X named Close inside the panel', () => {
    fakeAuth();
    render(<Harness />);
    const dialog = screen.getByRole('dialog', { name: 'Account 100006' });
    expect(within(dialog).getByText('Guest').className).toContain(ui.badge);
    expect(within(dialog).getByText('ACC100006').className).toContain(ui.num);
    const close = within(dialog).getByRole('button', { name: 'Close' });
    // An icon button: no "Close" text floating beside the title.
    expect(close.textContent).toBe('');
  });

  it('underline tabs, the API Keys tab with its count', async () => {
    fakeAuth([key('k1', 'bot-1', 'Wx9z', 'market_maker')]);
    render(<Harness />);
    const tabs = screen.getAllByRole('tab');
    for (const t of tabs) expect(t.className).toContain(ui.tab);
    await waitFor(() => {
      expect(tabs[1]?.textContent).toBe('API Keys 1');
    });
    expect(tabs[0]?.textContent).toBe('Profile & Funds');
  });

  it('the X, Escape and a press on the overlay close; a press in the panel does not', () => {
    fakeAuth();
    const onClose = vi.fn();
    render(<Harness onClose={onClose} />);
    const dialog = screen.getByRole('dialog');
    fireEvent.mouseDown(dialog);
    expect(onClose).not.toHaveBeenCalled();
    fireEvent.mouseDown(dialog.parentElement as HTMLElement);
    fireEvent.keyDown(dialog, { key: 'Escape' });
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    expect(onClose).toHaveBeenCalledTimes(3);
  });

  it('the Balance cards read the collateral view, "—" without it', () => {
    fakeAuth();
    const first = render(<Harness />);
    expect(screen.getAllByText('—')).toHaveLength(3);
    first.unmount();
    const net = new FakeNet();
    const orders = new OrdersClient({
      url: 'u',
      token: 't',
      socket: net.factory,
      timers: new FakeTimers(),
    });
    orders.start();
    net.last().open();
    net.last().emit({
      type: 'welcome',
      protocol: 1,
      feed: 1,
      heartbeatMs: 1000,
      account: 7,
      runId: 'r',
      cashDecimals: 6,
      xyzQuantum: '0.001',
    });
    render(<Harness orders={orders} />);
    act(() => {
      net.last().emit({
        type: 'collateral',
        seq: '9',
        t: '1',
        cash: '1000000000',
        xyz: '2500',
        equity: '1234560000',
        collateral: '1200000000',
        im: '200000000',
        mm: '100000000',
      });
    });
    const cards = screen.getByRole('region', { name: 'Balance' }).textContent;
    expect(cards).toContain('Equity · USDC1,234.56');
    expect(cards).toContain('Available · USDC1,000.00');
    expect(cards).toContain('XYZ balance · XYZ2.500');
  });

  it('deposit fields in the kit input with their units, quick adds, and the help on what a deposit does', async () => {
    const auth = fakeAuth();
    render(<Harness />);
    const usdc = screen.getByLabelText<HTMLInputElement>('USDC to deposit (USDC)');
    const lots = screen.getByLabelText<HTMLInputElement>('XYZ to deposit (lots)');
    expect(usdc.parentElement?.className).toContain(ui.inputBox);
    expect(usdc.parentElement?.textContent).toBe('USDC');
    expect(lots.parentElement?.textContent).toBe('lots');
    // The field's own line first, then the help on what a deposit does.
    const [, helpId] = (usdc.getAttribute('aria-describedby') ?? '').split(' ');
    const help = document.getElementById(helpId ?? '');
    expect(help?.textContent).toBe(DEPOSIT_HELP);
    fireEvent.click(screen.getByRole('button', { name: '+10k USDC' }));
    fireEvent.click(screen.getByRole('button', { name: '+1M USDC' }));
    expect(usdc.value).toBe('1010000');
    fireEvent.click(screen.getByRole('button', { name: 'lots up' }));
    fireEvent.click(screen.getByRole('button', { name: 'lots down' }));
    fireEvent.click(screen.getByRole('button', { name: 'lots down' }));
    expect(lots.value).toBe('0');
    fireEvent.click(screen.getByRole('button', { name: 'Deposit into live market' }));
    expect(await screen.findByText('Deposit accepted: +1,010,000 USDC.')).toBeTruthy();
    expect(auth.calls.find((c) => c.url === '/auth/deposit')?.body).toEqual({
      cash: 1_010_000_000_000,
      base: 0,
    });
    // The result line clears once an amount is edited (QA 72: it replaced
    // the dismissable banner that pushed the form down).
    fireEvent.click(screen.getByRole('button', { name: '+10k USDC' }));
    expect(screen.queryByText(/Deposit accepted/)).toBeNull();
  });
});

describe('28: the trading profile is a segmented control', () => {
  it('the active profile is pressed, never disabled; only the request in flight disables it', async () => {
    const auth = fakeAuth();
    render(<Harness />);
    const group = screen.getByRole('group', { name: 'Trading profile' });
    expect(document.getElementById(group.getAttribute('aria-describedby') ?? '')?.textContent).toBe(
      PROFILE_HELP,
    );
    const retail = within(group).getByRole<HTMLButtonElement>('button', { name: 'Retail' });
    const mm = within(group).getByRole<HTMLButtonElement>('button', { name: 'Market Maker' });
    expect(retail.className).toContain(ui.segmentTab);
    expect(retail.getAttribute('aria-pressed')).toBe('true');
    expect(mm.getAttribute('aria-pressed')).toBe('false');
    expect(retail.disabled).toBe(false);
    expect(mm.disabled).toBe(false);
    // The selected one again sends nothing.
    fireEvent.click(retail);
    expect(auth.calls.filter((c) => c.method === 'PATCH')).toHaveLength(0);
    fireEvent.click(mm);
    expect(auth.calls.filter((c) => c.method === 'PATCH')).toEqual([
      { method: 'PATCH', url: '/auth/account', body: { role: 'market_maker' } },
    ]);
    expect(retail.disabled).toBe(true);
    expect(mm.disabled).toBe(true);
    await act(async () => {
      auth.release();
      await Promise.resolve();
    });
    await waitFor(() => {
      expect(mm.getAttribute('aria-pressed')).toBe('true');
    });
    expect(retail.getAttribute('aria-pressed')).toBe('false');
    expect(mm.disabled).toBe(false);
    expect(retail.disabled).toBe(false);
  });
});

describe('17: the key list tells keys apart', () => {
  it('label, profile, scopes, the last 4 characters, created and expires; never the shared token start', async () => {
    fakeAuth([
      key('k1', 'bot-1', 'Wx9z', 'market_maker', ['trade', 'account']),
      key('k2', 'bot-2', 'Ab12', 'retail'),
    ]);
    render(<Harness />);
    await keysTab();
    const table = await screen.findByRole('table', { name: 'API keys' });
    expect([...table.querySelectorAll('th')].map((c) => c.textContent)).toEqual([
      'Label',
      'Profile',
      'Scopes',
      'Key',
      'Created',
      'Expires',
      'Actions',
    ]);
    const rows = [...table.querySelectorAll('tbody tr')].map((r) =>
      [...r.querySelectorAll('td')].map((c) => c.textContent),
    );
    expect(rows).toEqual([
      ['bot-1', 'MM', 'TradeAccount', '…Wx9z', '2 h ago', 'in 22 h', 'Revoke'],
      ['bot-2', 'Retail', 'Trade', '…Ab12', '2 h ago', 'in 22 h', 'Revoke'],
    ]);
    expect(table.textContent).not.toContain('eyJ');
    expect(table.querySelector('td[title]')?.getAttribute('title')).toBe('bot-1');
  });

  it('relative times in the largest whole unit', () => {
    expect(relativeText(100, 130)).toBe('just now');
    expect(relativeText(100, 100 + 59 * 60)).toBe('59 min ago');
    expect(relativeText(100 + 3 * 86_400, 100)).toBe('in 3 d');
  });

  it('no keys: the empty state, and the endpoints to connect with', async () => {
    fakeAuth();
    render(<Harness />);
    await keysTab();
    expect(await screen.findByText('No active API keys yet')).toBeTruthy();
    const connect = screen.getByRole('region', { name: 'connect with your key' });
    expect(within(connect).getByText('WebSocket')).toBeTruthy();
    expect(within(connect).getByText('REST')).toBeTruthy();
  });
});

describe('#25: a new key picks its scopes', () => {
  it('trade only by default; Account adds the account scope; the last scope stays', async () => {
    const auth = fakeAuth();
    render(<Harness />);
    await keysTab();
    const group = screen.getByRole('group', { name: 'Key scopes' });
    const trade = within(group).getByRole('button', { name: 'Trade' });
    const account = within(group).getByRole('button', { name: 'Account' });
    expect([trade.getAttribute('aria-pressed'), account.getAttribute('aria-pressed')]).toEqual([
      'true',
      'false',
    ]);
    expect(document.getElementById(group.getAttribute('aria-describedby') ?? '')?.textContent).toBe(
      SCOPE_HELP,
    );
    // The only scope cannot be taken off: a key with none could do nothing.
    fireEvent.click(trade);
    expect(trade.getAttribute('aria-pressed')).toBe('true');

    fireEvent.change(screen.getByLabelText('Key label'), { target: { value: 'trader' } });
    fireEvent.click(screen.getByRole('button', { name: 'Create API key' }));
    await screen.findByText('API key “trader” created');

    fireEvent.click(account);
    fireEvent.change(screen.getByLabelText('Key label'), { target: { value: 'ops' } });
    fireEvent.click(screen.getByRole('button', { name: 'Create API key' }));
    await screen.findByText('API key “ops” created');

    fireEvent.click(trade);
    expect([trade.getAttribute('aria-pressed'), account.getAttribute('aria-pressed')]).toEqual([
      'false',
      'true',
    ]);
    fireEvent.change(screen.getByLabelText('Key label'), { target: { value: 'admin' } });
    fireEvent.click(screen.getByRole('button', { name: 'Create API key' }));
    await screen.findByText('API key “admin” created');

    expect(
      auth.calls
        .filter((c) => c.method === 'POST')
        .map((c) => (c.body as { scopes: unknown }).scopes),
    ).toEqual([['trade'], ['trade', 'account'], ['account']]);
    const table = await screen.findByRole('table', { name: 'API keys' });
    await waitFor(() => {
      expect(
        [...table.querySelectorAll('tbody tr')].map(
          (r) => r.querySelectorAll('td')[2]?.textContent,
        ),
      ).toEqual(['Account', 'TradeAccount', 'Trade']);
    });
  });

  it('a press toggles a scope in its screen order; the last one stays', () => {
    expect(toggleScope(['trade'], 'account')).toEqual(['trade', 'account']);
    expect(toggleScope(['account'], 'trade')).toEqual(['trade', 'account']);
    expect(toggleScope(['trade', 'account'], 'trade')).toEqual(['account']);
    expect(toggleScope(['account'], 'account')).toEqual(['account']);
  });
});

describe('15: Revoke asks first', () => {
  it('one click sends nothing; Cancel keeps it; the confirm Revoke sends the DELETE', async () => {
    const auth = fakeAuth([key('k1', 'bot-1', 'Wx9z', 'market_maker')]);
    render(<Harness />);
    await keysTab();
    fireEvent.click(await screen.findByRole('button', { name: 'Revoke bot-1' }));
    expect(auth.calls.filter((c) => c.method === 'DELETE')).toHaveLength(0);
    const bar = screen.getByRole('alertdialog', { name: 'Revoke bot-1' });
    expect(bar.textContent).toContain('Revoke bot-1?');
    expect(bar.textContent).toContain(
      'Bots using it disconnect immediately from REST, WS, FIX and SBE.',
    );
    // The row's own Revoke hides while it asks; the safe answer has the focus.
    expect(screen.queryByRole('button', { name: 'Revoke bot-1' })).toBeNull();
    expect(document.activeElement?.textContent).toBe('Cancel');
    // Escape answers the confirm, not the modal.
    fireEvent.keyDown(bar, { key: 'Escape' });
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(screen.getByRole('dialog')).toBeTruthy();
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Revoke bot-1' }));
    fireEvent.click(screen.getByRole('button', { name: 'Revoke bot-1' }));
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(auth.calls.filter((c) => c.method === 'DELETE')).toHaveLength(0);
    fireEvent.click(screen.getByRole('button', { name: 'Revoke bot-1' }));
    fireEvent.click(
      within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Revoke' }),
    );
    await waitFor(() => {
      expect(auth.calls.filter((c) => c.method === 'DELETE')).toEqual([
        { method: 'DELETE', url: '/auth/api-keys/k1', body: null },
      ]);
    });
    expect(await screen.findByText('bot-1 revoked across REST, WS, FIX, and SBE.')).toBeTruthy();
    // The confirm is gone: the focus goes to the keys, not to the page (QA N112).
    await waitFor(() => {
      expect(document.activeElement).toBe(screen.getByRole('region', { name: 'Active keys' }));
    });
  });
});

describe('16: the shown token follows its key', () => {
  const create = async (label: string) => {
    fireEvent.change(screen.getByLabelText('Key label'), { target: { value: label } });
    fireEvent.click(screen.getByRole('button', { name: 'Create API key' }));
    await screen.findByText(`API key “${label}” created`);
  };

  it('revoking the key just created clears its token', async () => {
    fakeAuth();
    render(<Harness />);
    await keysTab();
    await create('fresh');
    const box = screen.getByRole('region', { name: 'new API key' });
    expect(within(box).getByText('Shown once')).toBeTruthy();
    expect(within(box).getByText('eyJzdWIiOiJm.SIG-1-Zq7f')).toBeTruthy();
    fireEvent.click(await screen.findByRole('button', { name: 'Revoke fresh' }));
    fireEvent.click(
      within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Revoke' }),
    );
    await screen.findByText('fresh revoked across REST, WS, FIX, and SBE.');
    expect(screen.queryByRole('region', { name: 'new API key' })).toBeNull();
    expect(screen.queryByText('eyJzdWIiOiJm.SIG-1-Zq7f')).toBeNull();
    expect(screen.queryByRole('button', { name: 'Copy key' })).toBeNull();
  });

  it('another key replaces it; closing forgets it', async () => {
    fakeAuth();
    const first = render(<Harness />);
    await keysTab();
    await create('one');
    await create('two');
    expect(screen.queryByText('eyJzdWIiOiJm.SIG-1-Zq7f')).toBeNull();
    expect(screen.getByText('eyJzdWIiOiJm.SIG-2-Zq7f')).toBeTruthy();
    first.unmount();
    render(<Harness />);
    await keysTab();
    await screen.findByRole('table', { name: 'API keys' });
    expect(screen.queryByRole('region', { name: 'new API key' })).toBeNull();
  });
});

describe('18: notices do not go stale', () => {
  it('a revoke notice is gone on Profile & Funds', async () => {
    fakeAuth([key('k1', 'bot-1', 'Wx9z', 'retail')]);
    render(<Harness />);
    await keysTab();
    fireEvent.click(await screen.findByRole('button', { name: 'Revoke bot-1' }));
    fireEvent.click(
      within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Revoke' }),
    );
    await screen.findByText(/revoked across/);
    fireEvent.click(screen.getByRole('tab', { name: 'Profile & Funds' }));
    expect(screen.queryByText(/revoked across/)).toBeNull();
  });
});
