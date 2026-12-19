// QA N22: the bars' spacing when a timeframe's bars are first shown. The
// chart kept the spacing it had, so six daily bars after 15m stood 1 or 2
// px wide against the right edge, the rest of the width empty. Few bars
// are now drawn wider, up to a cap, and many keep the library's default
// with the newest at the right; a zoom the user made is kept until the
// timeframe changes.

/**
 * Room right of the newest bar, in px: half the widest time label
 * ("09:33:15", 8 digits at the axis's 11 px) and a margin, so a label on
 * the newest bar is drawn whole.
 */
export const TIME_LABEL_ROOM_PX = 40;
/**
 * The bars' spacing as the chart opens (the library's default), which the
 * room is counted against: the room is given in bars (`rightOffset`), as
 * `rightOffsetPixels` hung the page in lightweight-charts 5.3. Also the
 * least spacing a fit sets: more bars than fit at it scroll.
 */
export const BAR_SPACING_PX = 6;
/** The widest spacing a fit sets: a handful of bars stays a readable size, not a wall. */
export const MAX_FIT_BAR_SPACING_PX = 48;

/**
 * The spacing that shows `n` bars on a time scale `width` px wide with
 * the time label's room right of the newest: as wide as fills the width,
 * between {@link BAR_SPACING_PX} and {@link MAX_FIT_BAR_SPACING_PX}. No
 * bars, or no width yet, is the default.
 */
export function fitBarSpacing(n: number, width: number): number {
  const room = width - TIME_LABEL_ROOM_PX;
  if (n <= 0 || room <= 0) return BAR_SPACING_PX;
  return Math.min(MAX_FIT_BAR_SPACING_PX, Math.max(BAR_SPACING_PX, room / n));
}

/** The last fit: the timeframe it was made for and the spacing it set. */
export interface BarFit {
  readonly tf: number;
  readonly spacing: number;
}

/** Spacings closer than this are the same (the library keeps floats). */
const SAME_SPACING_PX = 0.001;

/**
 * Whether the view is fitted again (`fitBarSpacing`, scrolled to the
 * newest bar) with `n` bars of timeframe `tf` on a time scale `width` px
 * wide at `spacing` now, `last` being the last fit (`null`: none yet).
 * Always for a timeframe not fitted yet (a switch, the chart's first bars);
 * within the timeframe only while the spacing is still the one the fit set
 * (a zoom of the user's stays) and the bars want another (a page of
 * history came, a bar was added to a few, the chart was resized). Never
 * without bars or before the chart has a width.
 */
export function shouldFit(
  last: BarFit | null,
  tf: number,
  n: number,
  spacing: number,
  width: number,
): boolean {
  if (n <= 0 || !(width > 0)) return false;
  if (last === null || last.tf !== tf) return true;
  if (Math.abs(spacing - last.spacing) > SAME_SPACING_PX) return false;
  return Math.abs(fitBarSpacing(n, width) - spacing) > SAME_SPACING_PX;
}
