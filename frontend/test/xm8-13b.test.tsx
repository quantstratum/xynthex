// @vitest-environment jsdom
// XM8-13: chart choices kept, the session-ended card, the kept-rows note,
// sentence empty states, and the nginx headers in one include.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import {
  CHART_PREFS_KEY,
  DEFAULT_CHART_PREFS,
  readChartPrefs,
  writeChartPrefs,
} from '../src/ui/chart/chartPrefs';
import { TokenGate } from '../src/ui/TokenGate';
import { KeptNote } from '../src/ui/Trading';

afterEach(cleanup);

const never = () => new Promise<never>(() => undefined);

function memory() {
  const m = new Map<string, string>();
  return {
    getItem: (k: string) => m.get(k) ?? null,
    setItem: (k: string, v: string) => {
      m.set(k, v);
    },
    raw: m,
  };
}

describe('the chart keeps its interval, indicators and type', () => {
  it('reads back what was written, for every instrument', () => {
    const s = memory();
    writeChartPrefs(s, { tf: 60, overlays: ['vwap', 'rsi'], kind: 'line' });
    expect(readChartPrefs(s)).toEqual({ tf: 60, overlays: ['vwap', 'rsi'], kind: 'line' });
  });

  it('falls back to the defaults on anything it does not know', () => {
    const s = memory();
    expect(readChartPrefs(s)).toEqual(DEFAULT_CHART_PREFS);
    expect(readChartPrefs(null)).toEqual(DEFAULT_CHART_PREFS);
    s.raw.set(CHART_PREFS_KEY, '{not json');
    expect(readChartPrefs(s)).toEqual(DEFAULT_CHART_PREFS);
    s.raw.set(CHART_PREFS_KEY, JSON.stringify({ tf: 7, overlays: ['vwap', 'nope'], kind: 'bars' }));
    expect(readChartPrefs(s)).toEqual({
      tf: DEFAULT_CHART_PREFS.tf,
      overlays: ['vwap'],
      kind: DEFAULT_CHART_PREFS.kind,
    });
  });

  it('a storage that refuses does not throw', () => {
    const refusing = {
      setItem: () => {
        throw new Error('quota');
      },
    };
    expect(() => {
      writeChartPrefs(refusing, DEFAULT_CHART_PREFS);
    }).not.toThrow();
  });
});

describe('a token refused on a reconnect says the session ended', () => {
  const gate = (revoked: { hadSession: boolean; cod: 'on' | 'off' | null } | null) =>
    render(
      <TokenGate
        onToken={() => undefined}
        error="NotAuthorized"
        revoked={revoked}
        readPublicStatus={never}
      />,
    );

  it('names the session and what Cancel on disconnect does', () => {
    gate({ hadSession: true, cod: 'on' });
    const alert = screen.getByRole('alert');
    expect(alert.textContent).toMatch(/^Session ended/);
    expect(alert.textContent).toMatch(/expired or was revoked/);
    expect(alert.textContent).toMatch(/the venue cancels your resting orders/);
    cleanup();
    gate({ hadSession: true, cod: 'off' });
    expect(screen.getByRole('alert').textContent).toMatch(/your resting orders stay/);
  });

  it('a first refusal keeps the token copy', () => {
    gate(null);
    expect(screen.getByRole('alert').textContent).toMatch(/^API key not accepted/);
  });
});

describe('a list that keeps the newest says so', () => {
  it('shows the count only when rows were dropped', () => {
    render(<KeptNote shown={50} total={50} csv />);
    expect(document.body.textContent).toBe('');
    cleanup();
    render(<KeptNote shown={50} total={414} csv />);
    expect(document.body.textContent).toBe('Showing the latest 50 of 414; Export CSV has all.');
    cleanup();
    render(<KeptNote shown={50} total={60} />);
    expect(document.body.textContent).toBe('Showing the latest 50 of 60.');
  });
});

describe('nginx: one set of security headers, and gzip', () => {
  const dir = join(process.cwd(), '..', 'Docker');
  const conf = readFileSync(join(dir, 'nginx.conf.template'), 'utf8').replace(/#.*$/gm, '');
  const headers = readFileSync(join(dir, 'nginx-security-headers.conf'), 'utf8').replace(
    /#.*$/gm,
    '',
  );
  const include = 'include /etc/nginx/snippets/security-headers.conf;';

  it('every location with its own add_header includes the headers', () => {
    const blocks = conf.split(/\n {4}location /).slice(1);
    expect(blocks.length).toBeGreaterThan(4);
    for (const b of blocks) if (b.includes('add_header')) expect(b).toContain(include);
    // The server block too, and no header is written out anywhere else.
    expect(conf.split(include).length - 1).toBe(
      1 + blocks.filter((b) => b.includes('add_header')).length,
    );
    expect(conf).not.toMatch(/Content-Security-Policy|X-Frame-Options|Permissions-Policy/);
  });

  it('the include holds the policy, and /api/ answers are not stored', () => {
    expect(headers).toMatch(
      /Content-Security-Policy "default-src 'self';.*connect-src 'self' \$xynthex_connect_ws wss:\/\/\$http_host;.*frame-ancestors 'none'" always;/,
    );
    expect(headers).toMatch(/Permissions-Policy ".*clipboard-read=\(self\).*" always;/);
    expect(headers).toMatch(/X-Frame-Options DENY always;/);
    expect(/location \/api\/ \{[^}]*\}/.exec(conf)?.[0]).toMatch(
      /Cache-Control "no-store" always;/,
    );
  });

  it('compresses text at level 6 from 1 KiB', () => {
    for (const line of [
      'gzip on;',
      'gzip_comp_level 6;',
      'gzip_min_length 1024;',
      'gzip_vary on;',
      'gzip_types text/css application/javascript application/json image/svg+xml;',
    ])
      expect(conf).toContain(line);
  });
});
