// A press on something that may be gone before it is released: a level of a
// live book. The browser sends a click only to what was under the pointer at
// both ends, so a press whose row changed in between did nothing.

/** How far a pointer may move between its press and its release, in px: half a row. */
export const PRESS_SLOP = 10;
/** How long after a release its click may come: with a finger the browser sends it late, or not at all. */
export const CLICK_WAIT_MS = 350;
/** A click this soon after a release is that press's own. */
const SAME_PRESS_MS = 1_000;

/**
 * One press at a time. It acts on what was there when it began, once, as it
 * is released in the same place. It waits for the browser's click, if one
 * comes, so what the act moves on the page is not clicked by the same touch.
 */
export class Press {
  private ends: AbortController | null = null;
  private act: (() => void) | null = null;
  private timer: ReturnType<typeof setTimeout> | undefined;
  private released = -Infinity;
  /** The user has not scrolled, and the view is the one it began in. */
  private live = false;
  /** Of the clicks of the last press, the browser's own that still counts: on what was pressed. */
  private own: string | null = null;

  /**
   * The pointer went down on `what`. `act` is called if it comes up in the
   * same place, inside `box`. One that slid is left to the browser, whose
   * click counts if it is on `what` still.
   */
  begin(e: PointerEvent, what: string, box: HTMLElement, act: () => void): void {
    // The one before, released and still waiting for its click.
    this.settle();
    this.end();
    this.live = true;
    const ends = new AbortController();
    this.ends = ends;
    const up = (u: PointerEvent) => {
      if (u.pointerId !== e.pointerId || ends.signal.aborted) return;
      this.end();
      this.released = u.timeStamp;
      this.own = null;
      if (!this.live) return;
      const r = box.getBoundingClientRect();
      const inside =
        u.clientX >= r.left && u.clientX <= r.right && u.clientY >= r.top && u.clientY <= r.bottom;
      if (!inside || Math.hypot(u.clientX - e.clientX, u.clientY - e.clientY) > PRESS_SLOP) {
        this.own = what;
        return;
      }
      this.act = act;
      this.timer = setTimeout(
        () => {
          this.settle();
        },
        e.pointerType === 'mouse' ? 0 : CLICK_WAIT_MS,
      );
      window.addEventListener('click', this.clicked, true);
    };
    const gone = (c: PointerEvent) => {
      if (c.pointerId === e.pointerId) this.end();
    };
    // On its target too: one that left the page no longer tells the window.
    for (const at of [window, e.target]) {
      const on = at as HTMLElement | null;
      on?.addEventListener('pointerup', up, { capture: true, signal: ends.signal });
      on?.addEventListener('pointercancel', gone, { capture: true, signal: ends.signal });
    }
  }

  /** The press is not one any more: the user scrolls. Nor does its click count. */
  cancel(): void {
    this.live = false;
  }

  private end(): void {
    this.ends?.abort();
    this.ends = null;
  }

  /** What it was on is not there any more: nor does one already released act. */
  drop(): void {
    this.cancel();
    this.own = null;
    this.act = null;
    this.settle();
  }

  /**
   * Whether `click`, on `what`, is not to act: it is of a press that acted
   * or may not, or on another thing than the one pressed. The keyboard's and
   * a screen reader's always act.
   */
  took(click: MouseEvent, what: string): boolean {
    return click.detail > 0 && click.timeStamp - this.released < SAME_PRESS_MS && this.own !== what;
  }

  private readonly clicked = (e: MouseEvent) => {
    if (e.detail > 0) this.settle();
  };

  private settle(): void {
    clearTimeout(this.timer);
    window.removeEventListener('click', this.clicked, true);
    const act = this.act;
    this.act = null;
    act?.();
  }
}
