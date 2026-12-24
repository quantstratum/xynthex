// The wall clock the run's times are read against (QA N52). `startWall` and
// `endWall` are the server's, and a computer's clock may be minutes off: the
// countdown was off by as much. The `Date` header of each public status read
// says how far; a clock within the measure's own error is left as it is.

/** The `Date` header holds whole seconds: a smaller difference is not a wrong clock. */
export const CLOCK_TOLERANCE_MS = 2_000;

let offsetMs = 0;

/** Take the server's time from an answer's `Date` header, for a read sent at `sentMs` (`Date.now()`). */
export function noteServerDate(date: string | null | undefined, sentMs: number): void {
  const at = date === null || date === undefined ? NaN : Date.parse(date);
  if (Number.isNaN(at)) return;
  const nowMs = Date.now();
  const half = Math.max(0, nowMs - sentMs) / 2;
  // The header cuts the second it was written in: its middle, against the read's.
  const off = at + 500 - (nowMs - half);
  offsetMs = Math.abs(off) <= CLOCK_TOLERANCE_MS + half ? 0 : Math.round(off);
}

/** How often the page in view reads the server's time again. */
export const CLOCK_READ_MS = 120_000;

/**
 * Read the server's time again (`read`) each `CLOCK_READ_MS` while the page is in view and
 * when it comes back to it: a clock set while the page is open left the
 * countdown off until the next run (QA N52). Returns the stop.
 */
export function keepServerClock(read: () => void): () => void {
  const look = () => {
    if (!document.hidden) read();
  };
  const timer = setInterval(look, CLOCK_READ_MS);
  document.addEventListener('visibilitychange', look);
  return () => {
    clearInterval(timer);
    document.removeEventListener('visibilitychange', look);
  };
}

/** The server's wall time now, Unix ms: `Date.now()`, corrected when this computer's clock is off. */
export const wallNow = (): number => Date.now() + offsetMs;
