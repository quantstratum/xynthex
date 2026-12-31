import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { defineConfig, type Plugin } from 'vitest/config';
import react from '@vitejs/plugin-react';

// The gateway serves the built bundle on its own origin (ADR 0015
// decision 1). In development the Vite server proxies to it; the target
// is loopback unless XYNTHEX_GATEWAY says otherwise.
const gateway = process.env['XYNTHEX_GATEWAY'] ?? 'http://127.0.0.1:8080';

const NOTICES = 'THIRD_PARTY_NOTICES.txt';

// The release shown in the page footer: this package's version, which a
// test keeps equal to the Cargo workspace's (the web image's build context
// holds frontend/ only, so it cannot read Cargo.toml).
const VERSION = (
  JSON.parse(readFileSync(join(import.meta.dirname, 'package.json'), 'utf8')) as { version: string }
).version;

interface Manifest {
  readonly name: string;
  readonly version: string;
  readonly license?: string;
  readonly author?: string | { readonly name?: string; readonly email?: string };
  readonly dependencies?: Record<string, string>;
}

/** The runtime packages: `dependencies` and theirs, by name. */
function runtimePackages(root: string): Manifest[] {
  const read = (dir: string) =>
    JSON.parse(readFileSync(join(dir, 'package.json'), 'utf8')) as Manifest;
  const seen = new Map<string, Manifest>();
  const visit = (name: string) => {
    if (seen.has(name)) return;
    const m = read(join(root, 'node_modules', name));
    seen.set(name, m);
    for (const d of Object.keys(m.dependencies ?? {})) visit(d);
  };
  for (const d of Object.keys(read(root).dependencies ?? {})) visit(d);
  return [...seen.values()].sort((a, b) => a.name.localeCompare(b.name));
}

const mit = (holder: string) => `MIT License

Copyright (c) ${holder}

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
`;

/**
 * The licences of the code and fonts shipped in `dist` (the minifier drops
 * their comments): `THIRD_PARTY_NOTICES.txt` next to `index.html`, with each
 * runtime package's LICENSE and NOTICE files, and the fonts' OFL. Every
 * chunk starts with a comment that points to it (`postBanner`, added after
 * minification), and the packages' own legal comments are kept.
 */
function thirdPartyNotices(root: string): Plugin {
  return {
    name: 'xynthex-third-party-notices',
    apply: 'build',
    generateBundle() {
      const parts = [
        'Third-party software in this build, with its licences.',
        'The Xynthex code itself is under the licence of its repository.',
      ];
      for (const m of runtimePackages(root)) {
        const dir = join(root, 'node_modules', m.name);
        const files = readdirSync(dir).filter((f) => /^(licen[cs]e|notice|copying)/i.test(f));
        const author =
          typeof m.author === 'string' ? m.author : (m.author?.name ?? m.author?.email ?? m.name);
        const texts =
          files.length > 0
            ? files.map((f) => readFileSync(join(dir, f), 'utf8'))
            : m.license === 'MIT'
              ? [
                  `(The package ships no licence file; its package.json says MIT.)\n\n${mit(author)}`,
                ]
              : [
                  `(The package ships no licence file; its package.json says ${m.license ?? 'nothing'}.)`,
                ];
        parts.push(
          `${'='.repeat(72)}\n${m.name} ${m.version} (${m.license ?? 'unknown'})\n\n${texts.join('\n\n')}`,
        );
      }
      const ofl = join(root, 'src/ui/fonts/OFL.txt');
      if (existsSync(ofl)) {
        parts.push(
          `${'='.repeat(72)}\nGeist and Geist Mono fonts (OFL-1.1)\n\n${readFileSync(ofl, 'utf8')}`,
        );
      }
      this.emitFile({ type: 'asset', fileName: NOTICES, source: `${parts.join('\n\n')}\n` });
    },
  };
}

export default defineConfig({
  plugins: [react(), thirdPartyNotices(import.meta.dirname)],
  define: { __XYNTHEX_VERSION__: JSON.stringify(VERSION) },
  server: {
    proxy: {
      '/api': gateway,
      '/auth': process.env['XYNTHEX_AUTH'] ?? 'http://127.0.0.1:8081',
      '/ws': { target: gateway, ws: true },
    },
  },
  build: {
    // No source maps in the build (QA N26): served, they published every
    // source file in `sourcesContent`. The web image drops any `.map` too.
    sourcemap: false,
    rolldownOptions: {
      // The trading app and the admin panel (ADR 0033), a page each.
      input: ['index.html', 'admin.html'],
      output: {
        postBanner: `/*! Third-party licences: /${NOTICES} */`,
        comments: { legal: true },
      },
    },
  },
  test: {
    environment: 'node',
    include: ['test/**/*.test.ts', 'test/**/*.test.tsx'],
    setupFiles: ['test/setup.ts'],
  },
});
