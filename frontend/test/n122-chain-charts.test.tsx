// @vitest-environment jsdom
// QA N122: with All strikes the IV smile keeps a readable height, the rows
// scroll in their own box, and a low window folds the charts.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';

const read = (f: string) => readFileSync(join(process.cwd(), 'src/ui', f), 'utf8');

describe('QA N122: the chain gives way to its charts', () => {
  const css = read('OptionsChain.module.css');
  const src = read('OptionsChain.tsx');

  it('the charts keep 280 px and the rows scroll under a header that stays', () => {
    expect(css).toMatch(/\.lower \{[^}]*min-height: 280px;/);
    const wide = css.slice(css.indexOf('@media screen and (width >= 1024px)'));
    expect(wide).toMatch(/\.chain \{\s*flex: 0 1 auto;\s*min-height: 276px;/);
    expect(wide).toMatch(/\.wideRows \{[^}]*overflow-y: auto;/);
    expect(wide).toMatch(/\.wideRows thead th \{[^}]*position: sticky;/);
  });

  it('a low window folds them to their headers, with a named button', () => {
    expect(src).toMatch(/const CHARTS_FIT = 560;/);
    expect(css).toMatch(/\.lower\[data-folded='true'\] \{\s*flex: none;\s*min-height: 0;/);
    expect(src).toMatch(/aria-expanded=\{!folded\}/);
  });

  it('the note of the undrawn strikes is one line with its whole text in the title', () => {
    expect(css).toMatch(/\.undrawn \{[^}]*text-overflow: ellipsis;/);
    expect(src).toMatch(/title=\{undrawnText\}/);
  });
});
