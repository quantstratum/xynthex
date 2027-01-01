// @vitest-environment jsdom
// The admin panel (ADR 0033): sign in, the first password, the end of a
// session, the administrators and the audit log.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { Admin, endedText } from '../src/admin/Admin';
import { grouped, utc, type Administrator, type AuditEntry } from '../src/admin/api';
import { passwordProblem } from '../src/admin/SignIn';

const session = {
  id: 'a1',
  username: 'ops',
  mustChangePassword: false,
  expiresAt: 4_000_000_000,
  idleSecs: 1800,
};
const admin = (id: string, username: string, more: Partial<Administrator> = {}) => ({
  id,
  username,
  mustChangePassword: false,
  disabled: false,
  lastSignInAt: 1_798_693_920,
  createdAt: 1_798_000_000,
  sessions: 1,
  ...more,
});
const entry = (id: number, more: Partial<AuditEntry> = {}): AuditEntry => ({
  id,
  at: 1_798_693_920,
  by: 'ops',
  area: 'administrators',
  action: 'Disable',
  target: 'night',
  before: 'enabled',
  after: 'disabled',
  result: 'ok',
  ...more,
});

interface Answer {
  readonly status?: number;
  readonly body: unknown;
  readonly headers?: Record<string, string>;
}

/** A fake service: `routes` by "METHOD path", and what it was sent. */
function service(routes: Record<string, () => Answer>) {
  const calls: { what: string; query: string; body: unknown }[] = [];
  vi.stubGlobal(
    'fetch',
    vi.fn((url: string, init?: RequestInit) => {
      const [path = '', query = ''] = url.replace('/auth/admin', '').split('?');
      const what = `${init?.method ?? 'GET'} ${path}`;
      // The page is in use: not what these tests are about.
      if (what === 'POST /session/active') return Promise.resolve(new Response('{}'));
      const body: unknown = typeof init?.body === 'string' ? JSON.parse(init.body) : null;
      calls.push({ what, query, body });
      const a = routes[what]?.() ?? { status: 404, body: { error: `no ${what}` } };
      return Promise.resolve(
        new Response(JSON.stringify(a.body), {
          status: a.status ?? 200,
          headers: a.headers ?? {},
        }),
      );
    }),
  );
  return calls;
}
const signedOut = { status: 401, body: { error: 'not signed in' } };

beforeEach(() => {
  location.hash = '#administrators';
});
afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe('sign in', () => {
  it('says a wrong sign in, then signs in and shows the panel', async () => {
    let right = false;
    const calls = service({
      'GET /session': () => signedOut,
      'POST /session': () =>
        right
          ? { body: session }
          : { status: 401, body: { error: 'username or password is wrong' } },
      'GET /administrators': () => ({ body: { administrators: [admin('a1', 'ops')] } }),
    });
    const user = userEvent.setup();
    render(<Admin />);
    await user.type(await screen.findByLabelText('Username'), 'ops');
    await user.type(screen.getByLabelText('Password'), 'not this one');
    await user.click(screen.getByRole('button', { name: 'Sign in' }));
    expect((await screen.findByRole('alert')).textContent).toBe('Username or password is wrong.');
    expect(screen.getByLabelText<HTMLInputElement>('Password').value).toBe('');
    expect(screen.getByLabelText<HTMLInputElement>('Username').value).toBe('ops');
    right = true;
    await user.type(screen.getByLabelText('Password'), 'this one it is');
    await user.click(screen.getByRole('button', { name: 'Sign in' }));
    await screen.findByRole('heading', { name: 'Administrators' });
    expect(calls.filter((c) => c.what === 'POST /session').at(-1)?.body).toEqual({
      username: 'ops',
      password: 'this one it is',
    });
    // Nothing of it stays in the browser's storage.
    expect(
      JSON.stringify([Object.entries(localStorage), Object.entries(sessionStorage)]),
    ).not.toContain('this one');
  });

  it('waits the seconds the service says', async () => {
    service({
      'GET /session': () => signedOut,
      'POST /session': () => ({
        status: 429,
        body: { error: 'too many attempts' },
        headers: { 'Retry-After': '2' },
      }),
    });
    const user = userEvent.setup();
    render(<Admin />);
    await user.type(await screen.findByLabelText('Username'), 'ops');
    await user.type(screen.getByLabelText('Password'), 'not this one');
    const button = screen.getByRole<HTMLButtonElement>('button', { name: 'Sign in' });
    await user.click(button);
    await screen.findByText(/Try again in 2 s\./);
    expect(button.disabled).toBe(true);
    await waitFor(
      () => {
        expect(button.disabled).toBe(false);
      },
      { timeout: 4000 },
    );
  });

  it('a temporary password opens nothing but its change', async () => {
    const calls = service({
      'GET /session': () => signedOut,
      'POST /session': () => ({ body: { ...session, mustChangePassword: true } }),
      'PUT /password': () => ({ body: session }),
      'GET /administrators': () => ({ body: { administrators: [admin('a1', 'ops')] } }),
    });
    const user = userEvent.setup();
    render(<Admin />);
    await user.type(await screen.findByLabelText('Username'), 'ops');
    await user.type(screen.getByLabelText('Password'), 'the first password');
    await user.click(screen.getByRole('button', { name: 'Sign in' }));
    await screen.findByRole('heading', { name: 'Set a new password' });
    expect(screen.queryByRole('navigation')).toBeNull();
    await user.type(screen.getByLabelText(/^New password/), 'a password of mine');
    await user.type(screen.getByLabelText('Repeat new password'), 'another');
    await user.click(screen.getByRole('button', { name: 'Save and continue' }));
    expect(screen.getByRole('alert').textContent).toBe('The two passwords are not the same.');
    expect(calls.some((c) => c.what === 'PUT /password')).toBe(false);
    await user.clear(screen.getByLabelText('Repeat new password'));
    await user.type(screen.getByLabelText('Repeat new password'), 'a password of mine');
    await user.click(screen.getByRole('button', { name: 'Save and continue' }));
    await screen.findByRole('navigation');
    expect(calls.find((c) => c.what === 'PUT /password')?.body).toEqual({
      current: 'the first password',
      new: 'a password of mine',
    });
  });

  it('a panel that is off says so and offers no form', async () => {
    service({});
    render(<Admin />);
    await screen.findByRole('heading', { name: 'The admin panel is off' });
    expect(screen.queryByRole('textbox')).toBeNull();
  });
});

describe('the end of a session', () => {
  it('says why, from what the page knows', () => {
    const s = { ...session, expiresAt: 50_000 };
    expect(endedText(s, 49_000, 50_000)).toContain('12 h');
    expect(endedText(s, 10_000, 11_800)).toContain('30 min without activity');
    expect(endedText(s, 10_000, 11_799)).toContain('closed');
  });

  it('is seen without a click, and asks for the password of the same username', async () => {
    let stands = true;
    service({
      'GET /session': () => (stands ? { body: session } : signedOut),
      'GET /administrators': () => ({ body: { administrators: [admin('a1', 'ops')] } }),
    });
    render(<Admin />);
    // The list is there: the page has long been listening.
    await screen.findByRole('button', { name: 'Change password' });
    stands = false;
    act(() => {
      document.dispatchEvent(new Event('visibilitychange'));
    });
    await screen.findByRole('heading', { name: 'Session ended' });
    expect(screen.getByLabelText<HTMLInputElement>('Username').value).toBe('ops');
  });
});

describe('administrators', () => {
  const list = [
    admin('a1', 'ops'),
    admin('a2', 'night', { sessions: 2 }),
    admin('a3', 'spare', { disabled: true, sessions: 0, lastSignInAt: null }),
  ];
  const routes = {
    'GET /session': () => ({ body: session }),
    'GET /administrators': () => ({ body: { administrators: list } }),
  };
  const row = async (name: string) => {
    const cell = await screen.findByText(name, { selector: 'td' });
    const tr = cell.closest('tr');
    if (tr === null) throw new Error('no row');
    return within(tr);
  };

  it('offers for each what can be done, and nothing against oneself', async () => {
    service(routes);
    render(<Admin />);
    const names = (r: Awaited<ReturnType<typeof row>>) =>
      r.queryAllByRole('button').map((b) => b.textContent);
    expect(names(await row('night'))).toEqual(['Close sessions', 'Reset password…', 'Disable…']);
    expect(names(await row('spare'))).toEqual(['Enable']);
    expect(names(within(screen.getByText('you').closest('tr') as HTMLElement))).toEqual([
      'Change password',
    ]);
    screen.getByText('3 administrators · 2 enabled');
  });

  it('disables only after it is confirmed, with the focus on the way out', async () => {
    const calls = service({ ...routes, 'POST /administrators/a2/disable': () => ({ body: {} }) });
    const user = userEvent.setup();
    render(<Admin />);
    await user.click((await row('night')).getByRole('button', { name: 'Disable night' }));
    const dialog = screen.getByRole('dialog', { name: 'Disable night?' });
    expect(document.activeElement?.textContent).toBe('Cancel');
    await user.keyboard('{Escape}');
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(dialog.isConnected).toBe(false);
    expect(calls.some((c) => c.what.startsWith('POST'))).toBe(false);
    await user.click((await row('night')).getByRole('button', { name: 'Disable night' }));
    await user.click(screen.getByRole('button', { name: 'Disable' }));
    await screen.findByText('night is disabled and signed out.');
    expect(screen.queryByRole('dialog')).toBeNull();
  });

  it('gives the focus back to the button of a dialog where a click takes none (N261)', async () => {
    service({
      ...routes,
      'POST /administrators/a2/reset-password': () => ({
        body: { administrator: admin('a2', 'night'), temporaryPassword: 'aaaaa-bbbbb' },
      }),
    });
    const user = userEvent.setup();
    render(<Admin />);
    await row('night');
    for (const name of [
      'Add administrator',
      'Change password',
      'Reset password of night',
      'Disable night',
    ]) {
      const button = screen.getByRole('button', { name });
      act(() => {
        (document.activeElement as HTMLElement).blur();
      });
      // As WebKit: the click leaves the focus on the page.
      fireEvent.click(button);
      screen.getByRole('dialog');
      await user.keyboard('{Escape}');
      expect(screen.queryByRole('dialog')).toBeNull();
      expect(document.activeElement).toBe(button);
    }
    // And after the dialog that comes from another one.
    const reset = screen.getByRole('button', { name: 'Reset password of night' });
    reset.blur();
    fireEvent.click(reset);
    const sure = screen.getByRole('dialog', { name: 'Reset the password of night?' });
    fireEvent.click(within(sure).getByRole('button', { name: 'Reset password' }));
    await screen.findByText('aaaaa-bbbbb');
    await user.keyboard('{Escape}');
    expect(document.activeElement).toBe(reset);
  });

  it('shows a temporary password once', async () => {
    const calls = service({
      ...routes,
      'POST /administrators': () => ({
        status: 201,
        body: { administrator: admin('a4', 'new-one'), temporaryPassword: 'aaaaa-bbbbb' },
      }),
    });
    const user = userEvent.setup();
    render(<Admin />);
    await user.click(await screen.findByRole('button', { name: 'Add administrator' }));
    const dialog = within(screen.getByRole('dialog'));
    await user.type(dialog.getByRole('textbox'), 'a b');
    await user.click(dialog.getByRole('button', { name: 'Add administrator' }));
    expect(dialog.getByRole('alert').textContent).toBe('Use 3 to 32 letters, digits or -.');
    expect(calls.some((c) => c.what.startsWith('POST'))).toBe(false);
    await user.clear(dialog.getByRole('textbox'));
    await user.type(dialog.getByRole('textbox'), 'new-one');
    await user.click(dialog.getByRole('button', { name: 'Add administrator' }));
    await screen.findByRole('dialog', { name: 'new-one added' });
    screen.getByText('aaaaa-bbbbb');
    await user.click(screen.getByRole('button', { name: 'Done' }));
    expect(screen.queryByText('aaaaa-bbbbb')).toBeNull();
  });
});

describe('the audit log', () => {
  it('filters, pages and exports what the filter shows', async () => {
    location.hash = '#audit';
    const calls = service({
      'GET /session': () => ({ body: session }),
      'GET /administrators': () => ({ body: { administrators: [admin('a1', 'ops')] } }),
      'GET /audit': () =>
        calls.at(-1)?.query.includes('before=7') === true
          ? { body: { entries: [entry(3, { target: 'older' })], total: 1202 } }
          : {
              body: {
                entries: [
                  entry(10, {
                    area: 'run',
                    action: 'Stop run',
                    target: 'r-1',
                    result: 'refused',
                    reason: 'the next run has not started',
                  }),
                  entry(9),
                  entry(8, { action: 'Change speed', target: 'r-1', result: 'requested' }),
                  entry(7, { before: '', result: 'limited' }),
                ],
                total: 1202,
              },
            },
    });
    const user = userEvent.setup();
    render(<Admin />);
    await screen.findByText(/1,202 entries/);
    expect(screen.getAllByText('Disable · night')).toHaveLength(2);
    screen.getByText('Limited');
    const result = (action: string) =>
      screen.getByText(action).closest('tr')?.querySelector('[data-label="Result"]')?.textContent;
    expect(result('Stop run · r-1')).toBe('refusedThe next run has not started.');
    // One nobody recorded an answer to.
    expect(result('Change speed · r-1')).toBe('Requested, no answer');
    await user.click(screen.getByRole('button', { name: 'Show older entries' }));
    await screen.findByText('Disable · older');
    await user.click(screen.getByRole('button', { name: 'Sign in' }));
    await waitFor(() => {
      expect(calls.at(-1)?.query).toContain('area=sign_in');
    });
    await user.selectOptions(screen.getByLabelText('Period'), 'All time');
    await user.selectOptions(screen.getByLabelText('By'), 'By unknown');
    expect(screen.getByRole('link', { name: 'Export CSV' }).getAttribute('href')).toBe(
      '/auth/admin/audit.csv?area=sign_in&by=unknown',
    );
  });
});

describe('an administrator with a name of the log', () => {
  const routes = {
    'GET /session': () => ({ body: session }),
    'GET /administrators': () => ({
      body: { administrators: [admin('a1', 'ops'), admin('a2', 'unknown')] },
    }),
    'GET /audit': () => ({ body: { entries: [entry(9)], total: 1 } }),
  };

  it('is once in the filter (N260)', async () => {
    location.hash = '#audit';
    service(routes);
    render(<Admin />);
    await screen.findByRole('option', { name: 'By ops' });
    expect(
      within(screen.getByLabelText('By'))
        .getAllByRole('option')
        .map((o) => o.textContent),
    ).toEqual(['By anyone', 'By ops', 'By unknown', 'By deployment']);
  });

  it('is not made: the form says why (N260)', async () => {
    service({
      ...routes,
      'POST /administrators': () => ({
        status: 400,
        body: { error: 'That username is reserved.' },
      }),
    });
    const user = userEvent.setup();
    render(<Admin />);
    await user.click(await screen.findByRole('button', { name: 'Add administrator' }));
    const dialog = within(screen.getByRole('dialog'));
    await user.type(dialog.getByRole('textbox'), 'Deployment');
    await user.click(dialog.getByRole('button', { name: 'Add administrator' }));
    expect((await dialog.findByRole('alert')).textContent).toBe('That username is reserved.');
  });
});

describe('the keyboard', () => {
  const night = admin('a2', 'night', { sessions: 2 });
  const spare = admin('a3', 'spare', { disabled: true, sessions: 0 });
  const routes = {
    'GET /session': () => ({ body: session }),
    'GET /administrators': () => ({
      body: { administrators: [admin('a1', 'ops'), night, spare] },
    }),
    'GET /audit': () => ({ body: { entries: [entry(9)], total: 1 } }),
  };
  const focused = () => document.activeElement;

  it('stays in the open menu, and Escape closes it from anywhere', async () => {
    service(routes);
    const user = userEvent.setup();
    render(<Admin />);
    const button = await screen.findByRole('button', { name: 'Menu' });
    await user.click(button);
    expect(focused()?.textContent).toBe('Administrators');
    await user.tab();
    expect(focused()?.textContent).toBe('Audit log');
    await user.tab();
    expect(focused()?.getAttribute('aria-label')).toBe('Close menu');
    await user.tab({ shift: true });
    expect(focused()?.textContent).toBe('Audit log');
    (focused() as HTMLElement).blur();
    await user.keyboard('{Escape}');
    expect(button.getAttribute('aria-expanded')).toBe('false');
    expect(focused()).toBe(button);
  });

  it('a section chosen in the menu takes the focus, and names the tab', async () => {
    service(routes);
    const user = userEvent.setup();
    render(<Admin />);
    await user.click(await screen.findByRole('button', { name: 'Menu' }));
    expect(document.title).toBe('Administrators · Xynthex Admin');
    await user.click(screen.getByRole('link', { name: 'Audit log' }));
    await waitFor(() => {
      expect(focused()).toBe(screen.getByRole('heading', { name: 'Audit log' }));
    });
    expect(document.title).toBe('Audit log · Xynthex Admin');
  });

  it('stays in the row of an action, while it waits and when its button goes', async () => {
    let sessions = 2;
    let answer = () => {};
    service({
      ...routes,
      'GET /administrators': () => ({
        body: { administrators: [admin('a1', 'ops'), { ...night, sessions }] },
      }),
      'POST /administrators/a2/close-sessions': () => {
        sessions = 0;
        return { body: {} };
      },
    });
    const real = fetch;
    vi.stubGlobal('fetch', async (url: string, init?: RequestInit) => {
      if (init?.method === 'POST')
        await new Promise<void>((done) => {
          answer = done;
        });
      return real(url, init);
    });
    const user = userEvent.setup();
    render(<Admin />);
    const button = await screen.findByRole('button', { name: 'Close sessions of night' });
    button.focus();
    await user.keyboard('{Enter}');
    expect(button.getAttribute('aria-disabled')).toBe('true');
    expect(focused()).toBe(button);
    answer();
    await waitFor(() => {
      expect(button.isConnected).toBe(false);
    });
    await waitFor(() => {
      expect(focused()?.getAttribute('aria-label')).toBe('Reset password of night');
    });
  });

  it('goes to the first older entry; if they fail, those on screen stay', async () => {
    location.hash = '#audit';
    let fails = true;
    const calls = service({
      ...routes,
      'GET /audit': () => {
        if (calls.at(-1)?.query.includes('before=') !== true)
          return { body: { entries: [entry(9)], total: 2 } };
        return fails
          ? { status: 503, body: { error: 'busy' } }
          : { body: { entries: [entry(3, { target: 'older' })], total: 2 } };
      },
    });
    const user = userEvent.setup();
    render(<Admin />);
    (await screen.findByRole('button', { name: 'Show older entries' })).focus();
    await user.keyboard('{Enter}');
    expect((await screen.findByRole('alert')).textContent).toContain(
      'Could not load older entries.',
    );
    screen.getByText('Disable · night');
    fails = false;
    expect(focused()?.textContent).toBe('Show older entries');
    await user.keyboard('{Enter}');
    const cell = await screen.findByText('Disable · older');
    expect(focused()).toBe(cell.closest('tr'));
    expect(screen.queryByRole('alert')).toBeNull();
  });
});

describe('small rules', () => {
  it('a new password', () => {
    expect(passwordProblem('short', 'short')).toBe('Use at least 12 characters.');
    expect(passwordProblem('long enough now', 'long enough now')).toBeNull();
  });
  it('times and counts', () => {
    expect(utc(0, 'second')).toBe('1970-01-01 00:00:00 UTC');
    expect(utc(1_798_693_920)).toMatch(/^2026-12-31 \d\d:\d\d UTC$/);
    expect([0, 999, 1000, 1234567].map(grouped)).toEqual(['0', '999', '1,000', '1,234,567']);
  });
  it('the web image serves the page at /admin, not to be indexed', () => {
    const root = join(process.cwd(), '..');
    const conf = readFileSync(join(root, 'Docker', 'nginx.conf.template'), 'utf8');
    const at = /location = \/admin \{([^}]*)\}/.exec(conf)?.[1] ?? '';
    expect(at).toContain('try_files /admin.html =404;');
    expect(at).toContain('include /etc/nginx/snippets/security-headers.conf;');
    expect(readFileSync(join(root, 'frontend', 'admin.html'), 'utf8')).toContain(
      'content="noindex, nofollow"',
    );
  });
});
