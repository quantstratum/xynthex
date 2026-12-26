// @vitest-environment jsdom
// QA N117, D27 and D28: a finger on the candles scrolls the page, the
// smile's axis follows the marks, and the book's side icons differ by shape.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import { paddedRange } from '../src/ui/OptionsChain';

const src = (f: string) => readFileSync(join(process.cwd(), 'src/ui', f), 'utf8');

describe('paddedRange (D27)', () => {
  it('leaves a tenth of the span on each side and skips the missing', () => {
    expect(paddedRange([null, 40, 60, null])).toEqual([38, 62]);
    expect(paddedRange([null, null])).toBeNull();
  });
  it('gives one value a range of its own', () => {
    expect(paddedRange([50])).toEqual([45, 55]);
    expect(paddedRange([0])).toEqual([-0.1, 0.1]);
  });
});

describe('the candles (N117)', () => {
  it('leave a vertical drag to the page', () => {
    expect(src('chart/CandleChart.tsx')).toContain('handleScroll: { vertTouchDrag: false }');
  });
});

describe('the book side icons (D28)', () => {
  it('stand where the side stands in the ladder', () => {
    const book = src('OrderBook.tsx');
    expect(book).toContain("['ask', 'ask', null, 'bid', 'bid']");
    expect(book).toContain("[null, null, null, 'bid', 'bid']");
    expect(book).toContain("['ask', 'ask', null, null, null]");
  });
});
