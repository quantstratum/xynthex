// The admin panel's layout: what stays on screen while a section scrolls.
// jsdom has no layout, so this reads the rules.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';

const css = readFileSync(join(process.cwd(), 'src/admin/Admin.module.css'), 'utf8');
const wideAt = css.indexOf('@media (width >= 1024px) {');
const wide = css.slice(wideAt, css.indexOf('\n}\n', wideAt));
const rule = (of: string, selector: string) => {
  const at = of.indexOf(`${selector} {`);
  return at === -1 ? '' : of.slice(at, of.indexOf('}', at));
};

describe('where the rows are blocks', () => {
  it('what selects every actor is in sight, with its words', () => {
    const at = css.indexOf('@media (width < 960px) or (1024px <= width < 1200px) {');
    const blocks = css.slice(at, css.indexOf('\n}\n', at));
    expect(at).toBeGreaterThan(-1);
    expect(rule(blocks, '  .table thead:has(.pick:enabled)')).toContain('clip-path: none;');
    expect(rule(blocks, '  .table thead:has(.pick:enabled) th:first-child')).toMatch(
      /position: static;[\s\S]*clip-path: none;/,
    );
    expect(rule(blocks, '  .pickAll > span')).toContain('display: inline;');
  });
});

describe('on a desktop', () => {
  it('the menu stays under the strip, as tall as the window, and scrolls by itself', () => {
    expect(wideAt).toBeGreaterThan(-1);
    expect(rule(wide, '  .top')).toMatch(/position: sticky;\s+top: 0;/);
    const nav = rule(wide, '  .nav');
    expect(nav).toMatch(/position: sticky;\s+top: 28px;/);
    expect(nav).toContain('height: calc(100dvh - 28px);');
    expect(nav).toContain('overflow-y: auto;');
    // Its items keep their height in a short window.
    expect(rule(wide, '  .nav > *')).toContain('flex: none;');
  });

  it('what is sticky in the section stops under the strip', () => {
    expect(rule(wide, '  .app .table th')).toContain('top: 28px;');
    expect(rule(wide, '  .drawer')).toContain('top: 32px;');
  });

  it('the focus stops clear of the strip, the table head and the selection bar', () => {
    expect(rule(wide, '  html:has(.app)')).toContain('scroll-padding-top: 56px;');
    // On a phone the bar takes two rows.
    expect(css.match(/html:has\(\.chosen\) \{\s+scroll-padding-bottom: \d+px;/g)).toHaveLength(2);
  });
});
