// Writes the landing into dist/index.html, so it can be read without
// JavaScript. The app replaces it with the same text and the login card.
import { readFile, rm, writeFile } from 'node:fs/promises';
import { build } from 'vite';

await build({
  logLevel: 'error',
  ssr: { noExternal: true },
  build: { ssr: 'src/prerender.tsx', outDir: '.ssr', copyPublicDir: false },
});
const { html } = await import('./.ssr/prerender.js');
await rm('.ssr', { recursive: true });

const root = '<div id="root"></div>';
const page = await readFile('dist/index.html', 'utf8');
if (page.split(root).length !== 2) throw new Error('index.html: expected one empty root');
const body = html();
if (body.split('<h1').length !== 2) throw new Error('prerender: expected one h1');
if (/\sstyle="/.test(body)) throw new Error('prerender: the CSP refuses inline styles');
await writeFile(
  'dist/index.html',
  page.replace(root, () => `<div id="root">${body}</div>`),
);
