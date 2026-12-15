// @vitest-environment jsdom
// QA batch 1: the login card's findings.
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { TokenGate } from '../src/ui/TokenGate';

afterEach(cleanup);

describe('site footer', () => {
  it('shows the Xynthex release, equal to the Cargo workspace version, and links QuantStratum', async () => {
    const { SiteFooter, XYNTHEX_VERSION } = await import('../src/ui/SiteFooter');
    const cargo = readFileSync(join(__dirname, '../../Cargo.toml'), 'utf8');
    const ws = /\[workspace\.package\][^[]*?\nversion = "([^"]+)"/.exec(cargo)?.[1];
    expect(XYNTHEX_VERSION).toBe(ws);
    render(<SiteFooter />);
    expect(screen.getByText(`Xynthex v${XYNTHEX_VERSION}`)).toBeTruthy();
    expect(screen.getByRole('link', { name: 'quantstratum.com ↗' }).getAttribute('href')).toBe(
      'https://quantstratum.com',
    );
    const docs = screen.getByRole('link', { name: 'Documentation ↗' });
    expect(docs.getAttribute('href')).toBe('https://xynthex-docs.quantstratum.com');
    expect(docs.getAttribute('target')).toBe('_blank');
    expect(docs.getAttribute('rel')).toBe('noopener noreferrer');
  });
});

describe('login card (QA batch 1)', () => {
  it('lists the venue endpoints: REST and WS from the origin, FIX and SBE from the config', async () => {
    const { venueEndpoints } = await import('../src/ui/TokenGate');
    const loc = { protocol: 'https:', host: 'x.example', origin: 'https://x.example' };
    expect(venueEndpoints(loc, null)).toEqual([
      { protocol: 'WebSocket', url: 'x.example/ws', transport: 'WSS', copy: 'wss://x.example/ws' },
      {
        protocol: 'REST',
        url: 'x.example/api/v1',
        transport: 'HTTPS',
        copy: 'https://x.example/api/v1',
      },
    ]);
    const cfg = {
      googleEnabled: false,
      guestEnabled: true,
      apiOrigin: '',
      fixEndpoint: 'x.example:9878',
      sbeOeEndpoint: 'x.example:9879',
      sbeMdEndpoint: '',
    };
    expect(venueEndpoints(loc, cfg).map((e) => `${e.protocol} ${e.transport}`)).toEqual([
      'FIX 4.4 TLS',
      'SBE Order Entry TLS',
      'WebSocket WSS',
      'REST HTTPS',
    ]);
  });

  it('Connect with an empty token says so on the field and sends nothing', () => {
    const onToken = vi.fn();
    render(<TokenGate onToken={onToken} error={null} />);
    const field = screen.getByLabelText<HTMLInputElement>('Account token');
    fireEvent.change(field, { target: { value: '   ' } });
    fireEvent.click(screen.getByText('Connect'));
    expect(onToken).not.toHaveBeenCalled();
    expect(screen.getByRole('alert').textContent).toBe('Paste your account token.');
    expect(field.getAttribute('aria-invalid')).toBe('true');
    expect(field.getAttribute('aria-describedby')).toBe('token-note token-empty');
    expect(document.activeElement).toBe(field);
    fireEvent.change(field, { target: { value: 'tok' } });
    expect(screen.queryByRole('alert')).toBeNull();
    expect(field.getAttribute('aria-invalid')).toBe('false');
    fireEvent.click(screen.getByText('Connect'));
    expect(onToken).toHaveBeenCalledWith('tok', { remember: true, cod: 'on' });
  });

  it('holds the sign-in buttons disabled while the auth config loads', () => {
    const { rerender } = render(<TokenGate onToken={() => undefined} error={null} authLoading />);
    const guest = screen.getByText<HTMLButtonElement>('Continue with Temporary Account (24h)');
    expect(guest.closest('button')?.disabled).toBe(true);
    expect(screen.getByText('Continue with Google').closest('button')?.disabled).toBe(true);
    rerender(
      <TokenGate
        onToken={() => undefined}
        error={null}
        onGuestLogin={() => undefined}
        authConfig={{
          googleEnabled: true,
          guestEnabled: true,
          apiOrigin: '',
          fixEndpoint: '',
          sbeOeEndpoint: '',
          sbeMdEndpoint: '',
        }}
      />,
    );
    expect(
      screen.getByText('Continue with Temporary Account (24h)').closest('button')?.disabled,
    ).toBe(false);
    expect(screen.getByText('Continue with Google').closest('a')?.getAttribute('href')).toBe(
      '/auth/google/login',
    );
  });

  it('buttons are border-box, so an <a> button is as wide as a <button>', () => {
    const css = readFileSync(join(__dirname, '../src/ui/ui.module.css'), 'utf8');
    const rule = /\.button \{([^}]*)\}/.exec(css)?.[1] ?? '';
    expect(rule).toMatch(/box-sizing: border-box/);
  });
});

describe('login page: documentation link', () => {
  it('links the documentation site from the endpoints head and the footer, in a new tab', () => {
    render(<TokenGate onToken={() => undefined} error={null} />);
    // The landing draws its endpoints twice (CSS shows one), each with the link.
    const heads = screen.getAllByRole('link', { name: 'Read the documentation ↗' });
    expect(heads).toHaveLength(2);
    for (const a of heads) {
      expect(a.getAttribute('href')).toBe('https://xynthex-docs.quantstratum.com');
      expect(a.getAttribute('target')).toBe('_blank');
      expect(a.getAttribute('rel')).toBe('noopener noreferrer');
      expect(a.closest('section')?.getAttribute('aria-label')).toBe('connect your client');
    }
    expect(screen.getByRole('link', { name: 'Documentation ↗' }).getAttribute('href')).toBe(
      'https://xynthex-docs.quantstratum.com',
    );
  });
});
