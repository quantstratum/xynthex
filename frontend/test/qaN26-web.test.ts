// QA N26 to N29 on the web image: no source maps, a real robots.txt and
// favicon, a 404 for a path that names a file the build does not hold,
// and no plain ws: in the production CSP.
import { existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';

const root = join(process.cwd(), '..');
const read = (...p: string[]) => readFileSync(join(root, ...p), 'utf8');
const uncommented = (s: string) => s.replace(/#.*$/gm, '');
const conf = uncommented(read('Docker', 'nginx.conf.template'));
const headers = uncommented(read('Docker', 'nginx-security-headers.conf'));

/** The entries of an nginx `map <source> <name> { ... }` block. */
function mapEntries(name: string): [string, string][] {
  const block = new RegExp('map \\S+ \\$' + name + ' \\{([^}]*)\\}').exec(conf)?.[1] ?? '';
  return [...block.matchAll(/^\s*("[^"]*"|\S+)\s+("[^"]*"|\S+);/gm)].map((m) => [
    (m[1] ?? '').replace(/^"|"$/g, ''),
    (m[2] ?? '').replace(/^"|"$/g, ''),
  ]);
}

/** What a map gives a value: an exact key, else the first regex that matches, else default. */
function mapped(name: string, value: string): string {
  const entries = mapEntries(name);
  const exact = entries.find(([k]) => k === value);
  if (exact) return exact[1];
  const regex = entries.find(([k]) => k.startsWith('~') && new RegExp(k.slice(1)).test(value));
  if (regex) return regex[1];
  return entries.find(([k]) => k === 'default')?.[1] ?? '';
}

describe('N26: no source maps', () => {
  it('the build makes none and the image drops any', () => {
    const vite = read('frontend', 'vite.config.ts');
    expect(vite).toMatch(/sourcemap: false,/);
    expect(vite).not.toMatch(/sourcemap: (true|'hidden'|'inline')/);
    expect(read('Docker', 'Dockerfile.web')).toContain(
      "RUN npm run build && find dist -name '*.map' -delete",
    );
  });
});

describe('N29: robots.txt, the favicon and file paths', () => {
  it('robots.txt allows the app and keeps crawlers off the API', () => {
    const robots = read('frontend', 'public', 'robots.txt');
    expect(robots).toMatch(/^User-agent: \*$/m);
    expect(robots).toMatch(/^Disallow: \/api\/$/m);
    expect(robots).not.toMatch(/^Disallow: \/$/m);
  });

  it('a favicon.ico beside the SVG, both named by index.html', () => {
    const ico = readFileSync(join(root, 'frontend', 'public', 'favicon.ico'));
    // ICONDIR: reserved 0, type 1 (icon), at least one image.
    expect([...ico.subarray(0, 4)]).toEqual([0, 0, 1, 0]);
    expect(ico[4]).toBeGreaterThan(0);
    expect(existsSync(join(root, 'frontend', 'public', 'favicon.svg'))).toBe(true);
    const html = read('frontend', 'index.html');
    expect(html).toContain('<link rel="icon" href="/favicon.ico"');
    expect(html).toContain('<link rel="icon" type="image/svg+xml" href="/favicon.svg" />');
  });

  it('a path that names a file is file like; the app routes are not', () => {
    for (const path of [
      '/robots.txt',
      '/favicon.ico',
      '/.env',
      '/.git/HEAD',
      '/.git/config',
      '/wp-login.php',
      '/assets/index-abc.js.map',
      '/a/b.c',
    ])
      expect(mapped('xynthex_file_like', path), path).toBe('1');
    for (const path of ['/', '/index', '/trade', '/a/b', '/verify'])
      expect(mapped('xynthex_file_like', path), path).toBe('0');
  });

  it('the app fallback is only for paths that are not file like', () => {
    const slash = /location \/ \{([^}]*)\}/.exec(conf)?.[1] ?? '';
    expect(slash).toMatch(/try_files \$uri @app;/);
    expect(conf).not.toMatch(/try_files \$uri \/index\.html/);
    const app = /location @app \{([\s\S]*?)\n {4}\}/.exec(conf)?.[1] ?? '';
    expect(app).toMatch(/if \(\$xynthex_file_like\) \{\s*return 404;\s*\}/);
    expect(app).toMatch(/rewrite \^ \/index\.html break;/);
    expect(app).toContain('include /etc/nginx/snippets/security-headers.conf;');
  });
});

describe('CSP: no plain ws: on a public host', () => {
  it('connect-src names wss: for the host and ws: only through the local map', () => {
    const csp = /Content-Security-Policy "([^"]*)"/.exec(headers)?.[1] ?? '';
    const connect = /connect-src ([^;]*);/.exec(csp)?.[1] ?? '';
    expect(connect).toBe("'self' $xynthex_connect_ws wss://$http_host");
    expect(csp).not.toContain('ws://');
  });

  it('the map gives ws: to local development hosts only', () => {
    for (const host of ['xynthex.quantstratum.com', 'example.com', '10.0.0.5', 'localhost.example'])
      expect(mapped('xynthex_connect_ws', host), host).toBe('');
    for (const host of ['localhost', '127.0.0.1', '[::1]', 'app.localhost'])
      expect(mapped('xynthex_connect_ws', host), host).toBe('ws://$http_host');
  });
});
