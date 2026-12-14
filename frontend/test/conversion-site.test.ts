import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';

// The one conversion site (gateway.md 13.3; plan XM4-17): only units.ts
// scales ticks, lots or decimals into text or back. The lint rules ban
// parseFloat, Number() and toFixed; this test bans the scaling itself.
const SRC = new URL('../src/', import.meta.url).pathname;
const SCALING = [
  /\b10n\s*\*\*/,
  /\.padStart\(/,
  /\.padEnd\(/,
  /\bmantissa\b/,
  /BigInt\(/,
  /\bparseInt\b/,
  /\bparseFloat\b/,
  /\btoPrecision\b/,
  /\btoLocaleString\b/,
  /\bIntl\./,
  /\.map\(Number\)/,
  // hand scaling: bigint division or remainder by a literal
  /[/%]\s*[0-9_]+n\b/,
  // or multiplication by one
  /\*\s*[0-9_]+n\b/,
];

/** The source without comments, so a comment can neither hide nor fake a match. */
function code(text: string): string {
  return text.replace(/\/\*[\s\S]*?\*\//g, '').replace(/(^|[^:])\/\/.*$/gm, '$1');
}

function files(dir: string): string[] {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    return statSync(path).isDirectory() ? files(path) : [path];
  });
}

describe('conversion site', () => {
  it('no source file but units.ts scales numbers', () => {
    const offenders = files(SRC)
      .filter(
        (f) =>
          /\.tsx?$/.test(f) && !f.endsWith('/units.ts') && !f.endsWith('/chart/SeriesChart.tsx'),
      )
      .filter((f) => SCALING.some((re) => re.test(code(readFileSync(f, 'utf8')))));
    expect(offenders).toEqual([]);
  });
});

describe('conversion-site patterns', () => {
  it('catch scaling by multiplication and ignore comments', () => {
    const mul = /\*\s*[0-9_]+n\b/;
    expect(mul.test('const x = ticks * 100n;')).toBe(true);
    expect(mul.test('const x = ticks * tick;')).toBe(false);
    const strip = (t: string) =>
      t.replace(/\/\*[\s\S]*?\*\//g, '').replace(/(^|[^:])\/\/.*$/gm, '$1');
    expect(mul.test(strip('// ticks * 100n in a comment'))).toBe(false);
    expect(mul.test(strip('/* a * 100n */ const y = 1;'))).toBe(false);
  });
});
