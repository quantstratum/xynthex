// QA N22: a timeframe's bars fitted to the chart's width. Six daily bars
// after 15m stood 1 or 2 px wide against the right edge; few bars are now
// drawn wider (capped), many keep the default spacing, and a zoom of the
// user's is kept within the timeframe.
import { describe, expect, it } from 'vitest';
import {
  BAR_SPACING_PX,
  fitBarSpacing,
  MAX_FIT_BAR_SPACING_PX,
  shouldFit,
  TIME_LABEL_ROOM_PX,
} from '../src/ui/chart/barFit';

const WIDTH = 800;

describe('fitBarSpacing', () => {
  it('draws a few bars wider, up to the cap', () => {
    // Six daily bars on 800 px: capped, not 126 px each.
    expect(fitBarSpacing(6, WIDTH)).toBe(MAX_FIT_BAR_SPACING_PX);
    // Forty bars fill the width at 19 px.
    expect(fitBarSpacing(40, WIDTH)).toBeCloseTo((WIDTH - TIME_LABEL_ROOM_PX) / 40);
    expect(fitBarSpacing(40, WIDTH)).toBeGreaterThan(BAR_SPACING_PX);
  });

  it('keeps the default spacing when the bars fill the width at it', () => {
    expect(fitBarSpacing(500, WIDTH)).toBe(BAR_SPACING_PX);
    expect(fitBarSpacing(Math.ceil((WIDTH - TIME_LABEL_ROOM_PX) / BAR_SPACING_PX), WIDTH)).toBe(
      BAR_SPACING_PX,
    );
  });

  it('is the default without bars or width', () => {
    expect(fitBarSpacing(0, WIDTH)).toBe(BAR_SPACING_PX);
    expect(fitBarSpacing(6, 0)).toBe(BAR_SPACING_PX);
    expect(fitBarSpacing(6, TIME_LABEL_ROOM_PX)).toBe(BAR_SPACING_PX);
  });
});

describe('shouldFit', () => {
  it('fits a timeframe the chart has not fitted yet', () => {
    expect(shouldFit(null, 900, 6, BAR_SPACING_PX, WIDTH)).toBe(true);
    // 15m fitted, then 1d: fitted again whatever the spacing (a zoom at 15m too).
    expect(shouldFit({ tf: 900, spacing: BAR_SPACING_PX }, 86_400, 6, 2, WIDTH)).toBe(true);
  });

  it('waits for bars and a width', () => {
    expect(shouldFit(null, 86_400, 0, BAR_SPACING_PX, WIDTH)).toBe(false);
    expect(shouldFit(null, 86_400, 6, BAR_SPACING_PX, 0)).toBe(false);
  });

  it('keeps a zoom the user made within the timeframe', () => {
    const last = { tf: 86_400, spacing: MAX_FIT_BAR_SPACING_PX };
    expect(shouldFit(last, 86_400, 7, 20, WIDTH)).toBe(false);
    const many = { tf: 60, spacing: BAR_SPACING_PX };
    expect(shouldFit(many, 60, 2000, 3, WIDTH)).toBe(false);
  });

  it('keeps many bars at the default spacing as they come (the scroll stays)', () => {
    const last = { tf: 60, spacing: BAR_SPACING_PX };
    expect(shouldFit(last, 60, 2000, BAR_SPACING_PX, WIDTH)).toBe(false);
    expect(shouldFit(last, 60, 2001, BAR_SPACING_PX, WIDTH)).toBe(false);
  });

  it('fits again when the bars want another spacing and the user did not zoom', () => {
    // Folded one second bars stood in (8 bars, capped), then the
    // timeframe's history came (300 bars): back to the default.
    const few = { tf: 900, spacing: MAX_FIT_BAR_SPACING_PX };
    expect(shouldFit(few, 900, 300, MAX_FIT_BAR_SPACING_PX, WIDTH)).toBe(true);
    // Forty bars fitted, a forty first came: a little narrower.
    const s = fitBarSpacing(40, WIDTH);
    expect(shouldFit({ tf: 900, spacing: s }, 900, 41, s, WIDTH)).toBe(true);
    // The same bars on a wider chart.
    expect(shouldFit({ tf: 900, spacing: s }, 900, 40, s, WIDTH * 2)).toBe(true);
    // Nothing changed.
    expect(shouldFit({ tf: 900, spacing: s }, 900, 40, s, WIDTH)).toBe(false);
  });
});
